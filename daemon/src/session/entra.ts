// Target half of P693. The hub checks the endpoint kind and RDSAAD negotiation.
// The target independently checks the computer name, join and Cloud PC signals.
import { createHash, randomBytes } from "node:crypto";
import type { DesktopEntraSignInParams, DesktopEntraSignInResult } from "../protocol/generated/types.js";
import { RpcError } from "../protocol/rpc.js";
import { cancelled, entraSupport, openWebView, removeSignInFiles } from "./entra-windows.js";

const CLIENT = "a85cf173-4192-42f8-81fa-777a763e6e2c";
const DEFAULT = "https://login.microsoftonline.com/common";
const CLOUDS = ["login.microsoftonline.com", "login.microsoftonline.us", "login.partner.microsoftonline.cn"];
const invalid = () => new RpcError("invalid_params", "Expected a Cloud PC resource, PoP key confirmation and a Microsoft Entra authority.");
const failed = () => new RpcError("internal_error", "Could not complete Microsoft Entra sign-in.");

export function request(input: Record<string, unknown>, computer: string): DesktopEntraSignInParams {
  const { resource, reqCnf, loginHint } = input;
  const authority = input.authority ?? DEFAULT;
  if (typeof resource !== "string" || typeof reqCnf !== "string" || !/^[\w-]{1,512}$/.test(reqCnf)
    || (loginHint != null && (typeof loginHint !== "string" || loginHint.length > 512))
    || typeof authority !== "string" || !/^https:\/\/[a-z0-9.]+\/[a-z0-9][a-z0-9.-]{0,252}\/?$/i.test(authority)
    || !CLOUDS.includes(new URL(authority).hostname)) throw invalid();
  if (resource.toLowerCase() !== `ms-device-service://termsrv.wvd.microsoft.com/name/${computer}`.toLowerCase()) {
    const reason = "Target sign-in is available only for this Cloud PC's own desktop.";
    throw new RpcError("entra_not_eligible", reason, { reason });
  }
  const base = new URL(authority).href.replace(/\/$/, "");
  return { resource, reqCnf, authority: base, loginHint };
}

export function pkce() {
  const verifier = randomBytes(32).toString("base64url");
  const challenge = createHash("sha256").update(verifier).digest("base64url");
  return { verifier, challenge, state: randomBytes(32).toString("base64url") };
}

function authorityError(error: unknown, description: unknown, secrets: string[]): RpcError {
  if (typeof error !== "string" || !/^[a-z_]{1,80}$/.test(error)) return failed();
  if (error === "user_cancelled") return cancelled();
  const detail = typeof description === "string" ? description : "";
  if (secrets.some(s => s && (error.includes(s) || detail.includes(s) || detail.includes(encodeURIComponent(s))))) return failed();
  const aadsts = detail.match(/\bAADSTS\d+\b/)?.[0];
  return new RpcError("entra_authority", "Microsoft Entra refused the sign-in.", {
    error, error_description: detail.slice(0, 4096), aadsts,
  });
}

export function redirectCode(raw: string, redirect: string, state: string): string {
  if (!raw.startsWith(redirect + "?") || raw.includes("#")) throw failed();
  const params = new URLSearchParams(raw.slice(redirect.length + 1));
  if (params.getAll("state").length !== 1 || params.get("state") !== state) throw failed();
  const codes = params.getAll("code");
  if (params.has("error") && !codes.length) throw authorityError(params.get("error"), params.get("error_description"), [state]);
  if (params.has("error") || codes.length !== 1 || !codes[0]) throw failed();
  return codes[0];
}

type Http = typeof fetch;
async function endpoints(authority: string, signal: AbortSignal, http: Http) {
  const defaults = { authorize: authority + "/oauth2/v2.0/authorize", token: authority + "/oauth2/v2.0/token" };
  // Discovery may be unreachable on a managed network. Never send a code or
  // navigate an SSO-enabled WebView to an origin supplied by discovery.
  const response = await http(authority + "/v2.0/.well-known/openid-configuration", {
    redirect: "error", signal: AbortSignal.any([signal, AbortSignal.timeout(5000)]),
  }).catch(() => undefined);
  signal.throwIfAborted();
  if (!response?.ok) return defaults;
  const metadata = await response.json() as Record<string, unknown>;
  function endpoint(value: unknown): string {
    if (typeof value !== "string" || !value.startsWith(new URL(authority).origin + "/")) throw failed();
    const url = new URL(value);
    if (url.search || url.hash || url.origin !== new URL(authority).origin) throw failed();
    return url.href;
  }
  return { authorize: endpoint(metadata.authorization_endpoint), token: endpoint(metadata.token_endpoint) };
}

export async function authorize(
  params: DesktopEntraSignInParams, signal: AbortSignal, http: Http = fetch, browse = openWebView,
): Promise<DesktopEntraSignInResult> {
  const { resource, reqCnf, loginHint } = params;
  const authority = params.authority ?? DEFAULT;
  const redirect = new URL(authority).origin + "/common/oauth2/nativeclient";
  const { authorize, token } = await endpoints(authority, signal, http);
  const { verifier, challenge, state } = pkce();
  const common = { client_id: CLIENT, redirect_uri: redirect, scope: resource + "/user_impersonation" };
  const query = new URLSearchParams({
    ...common, response_type: "code", response_mode: "query", state,
    code_challenge: challenge, code_challenge_method: "S256",
  });
  if (loginHint) query.set("login_hint", loginHint);
  const code = redirectCode(await browse(authorize + "?" + query, redirect, signal), redirect, state);
  const secrets = [code, verifier, state];
  async function post(url: string, fields: Record<string, string>) {
    signal.throwIfAborted();
    const response = await http(url, {
      method: "POST", body: new URLSearchParams(fields), redirect: "error",
      signal: AbortSignal.any([signal, AbortSignal.timeout(20000)]),
    });
    const data = await response.json() as Record<string, unknown>;
    if (data.error) throw authorityError(data.error, data.error_description, secrets);
    if (!response.ok) throw failed();
    return data;
  }
  const grant = await post(token, {
    ...common, grant_type: "authorization_code", code, req_cnf: reqCnf, code_verifier: verifier,
  });
  const accessToken = grant.access_token;
  if (typeof accessToken !== "string" || !accessToken || typeof grant.token_type !== "string"
    || grant.token_type.toLowerCase() !== "pop") throw failed();
  secrets.push(accessToken);
  const { Nonce } = await post(authority + "/oauth2/token", { grant_type: "srv_challenge" });
  if (typeof Nonce !== "string" || !Nonce) throw failed();
  return { accessToken, aadNonce: Nonce, resource };
}

// One WebView at a time. Never remove files while another link is loading them.
// All exceptions crossing into the connection logger must be safe RpcErrors.
let busy = false;
async function exclusive<T>(run: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  if (busy) throw new RpcError("limit_exceeded", "Another Cloud PC sign-in operation is in progress.");
  busy = true;
  try {
    return await run();
  } catch (e) {
    if (signal?.aborted) throw cancelled();
    throw e instanceof RpcError ? e : failed();
  } finally {
    busy = false;
  }
}

export function signIn(input: Record<string, unknown>, signal: AbortSignal) {
  return exclusive(async () => {
    const computer = await entraSupport();
    if (computer instanceof RpcError) throw computer;
    return authorize(request(input, computer), signal);
  }, signal);
}

// Still available when Windows has since left Entra or lost its runtime.
export function removeEntra() {
  return exclusive(removeSignInFiles);
}

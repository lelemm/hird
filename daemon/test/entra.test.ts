import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";
import { rmSync } from "node:fs";
import { TestClient, startDaemon, tmpHome } from "./helpers.js";
import { RpcError } from "../src/protocol/rpc.js";
import { authorize, pkce, redirectCode, request } from "../src/session/entra.js";
import { azureAdJoined, eligibility, powershellPath, signInScript } from "../src/session/entra-windows.js";

const joined = [
  "+----------------------------------------------------------------------+",
  "| Device State                                                         |",
  "+----------------------------------------------------------------------+",
  "             AzureAdJoined : YES",
  "          EnterpriseJoined : NO",
  "              DomainJoined : NO",
  "               Device Name : CPC-01",
  "          WorkplaceJoined : YES",
].join("\r\n");

const pc = {
  manufacturer: "Microsoft Corporation", name: "CPC-01", model: "Cloud PC Enterprise 4vCPU/16GB/128GB",
  status: joined, runtime: true, arch: "AMD64",
};
const resource = "ms-device-service://termsrv.wvd.microsoft.com/name/CPC-01";
const input = { resource, reqCnf: "sample" };
const authority = "https://login.microsoftonline.com/common";
const redirect = authority + "/oauth2/nativeclient";
const signal = new AbortController().signal;

test("dsregcmd requires exactly one affirmative device join", () => {
  assert.ok(azureAdJoined(joined));
  assert.ok(!azureAdJoined("             AzureAdJoined : NO\r\n"));
  assert.ok(!azureAdJoined(" WorkplaceJoined : YES"));
  assert.ok(!azureAdJoined(joined + "\nAzureAdJoined : NO"));
  assert.ok(!azureAdJoined("AzureAdJoined : YES?"));
});

test("join, distinct Cloud PC model and WebView runtime are all required", () => {
  assert.equal(eligibility(pc), "CPC-01");
  assert.equal(eligibility({ ...pc, model: "Windows 365 Enterprise" }), "CPC-01");
  for (const change of [{ status: "AzureAdJoined : NO" }, { model: "Virtual Machine" }, { manufacturer: "QEMU" }, { model: "" }]) {
    assert.equal((eligibility({ ...pc, ...change }) as RpcError).code, "entra_not_eligible");
  }
  assert.equal((eligibility({ ...pc, runtime: false }) as RpcError).code, "entra_policy_blocked");
});

test("Windows PowerShell uses absolute paths, URL input is inert stdin data", () => {
  assert.equal(powershellPath("linux", "6.1"), undefined);
  assert.equal(powershellPath("linux", "5.15-microsoft-standard-WSL2"), "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe");
  assert.equal(powershellPath("win32", "", "D:\\Windows"), "D:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
  const url = "https://example.invalid/?hint='\n$(Write-Output INJECT)\n#é";
  const { script, recovery } = signInScript(url, redirect);
  assert.ok(!recovery.includes("INJECT") && !recovery.includes("FromBase64String"));
  assert.ok(!/\$profile\b/i.test(script));
  assert.ok(!script.includes("INJECT") && !script.includes(redirect));
  const data = script.match(/FromBase64String\('([a-zA-Z0-9+/=]+)'\)/)![1];
  assert.equal(JSON.parse(Buffer.from(data, "base64").toString()).authorize, url);
  assert.match(script, /CoreWebView2EnvironmentOptions\]::new\(\$null,\$null,\$null,\$true,\$null\)/);
  assert.ok(script.indexOf("Get-FileHash -InputStream") < script.indexOf("[IO.Compression.ZipArchive]"));
  assert.ok(script.endsWith("}\n\n"));
});

test("only this machine's resource and trusted Microsoft authorities are accepted", () => {
  assert.equal(request(input, "cpc-01").authority, authority);
  assert.throws(() => request(input, "other"), { code: "entra_not_eligible" });
  for (const bad of ["http://login.microsoftonline.com/common", authority + "/../other", "https://login.microsoftonline.com.invalid/common", authority + "?x", "https://example.org/common"]) {
    assert.throws(() => request({ ...input, authority: bad }, pc.name), { code: "invalid_params" });
  }
  const us = "https://login.microsoftonline.us/organizations";
  assert.equal(request({ ...input, authority: us + "/" }, pc.name).authority, us);
});

test("fresh independent PKCE verifier and state, S256 without padding", () => {
  const a = pkce();
  assert.match(a.verifier, /^[\w-]{43}$/);
  assert.match(a.state, /^[\w-]{43}$/);
  assert.notEqual(a.state, a.verifier);
  assert.notEqual(a.state, pkce().state);
  assert.equal(a.challenge, createHash("sha256").update(a.verifier).digest("base64url"));
});

test("only one matching state, exact redirect and unambiguous code or AADSTS error", () => {
  const parse = (q: string) => redirectCode(redirect + "?" + q, redirect, "right");
  assert.equal(parse("code=a%2Bb&state=right"), "a+b");
  for (const q of ["code=private", "code=private&state=no", "state=right&state=right&code=x", "state=right&code=x&code=y",
    "state=right&code=x&error=denied", "state=no&error=access_denied", "state=right&code="]) {
    assert.throws(() => parse(q), { code: "internal_error" });
  }
  assert.throws(() => redirectCode(redirect + "/?state=right&code=x", redirect, "right"));
  assert.throws(() => parse("state=right&error=access_denied&error_description=AADSTS53003%3A+blocked"), {
    code: "entra_authority", data: { error: "access_denied", error_description: "AADSTS53003: blocked", aadsts: "AADSTS53003" },
  });
  assert.throws(() => parse("state=right&error=user_cancelled"), { code: "entra_cancelled" });
});

test("discovery, browser, PoP redemption and v1 challenge run in order", async () => {
  const calls: string[] = [];
  let challenge = "";
  const loginHint = "one+two@example.org";
  const result = await authorize({ ...input, loginHint }, signal, async (url, init) => {
    calls.push(String(url));
    assert.equal(init?.redirect, "error");
    if (!init?.method) return Response.json({ authorization_endpoint: authority + "/start", token_endpoint: authority + "/redeem" });
    const form = init.body as URLSearchParams;
    if (form.get("grant_type") === "srv_challenge") {
      assert.equal(form.toString(), "grant_type=srv_challenge");
      return Response.json({ Nonce: "sample-nonce" });
    }
    assert.equal(form.get("code"), "sample-code");
    assert.equal(form.get("scope"), resource + "/user_impersonation");
    assert.equal(form.get("req_cnf"), input.reqCnf);
    assert.equal(form.get("grant_type"), "authorization_code");
    assert.equal(form.get("redirect_uri"), redirect);
    assert.equal(createHash("sha256").update(form.get("code_verifier")!).digest("base64url"), challenge);
    return Response.json({ access_token: "sample-token", token_type: "pop" });
  }, async (address, target) => {
    const url = new URL(address);
    calls.push(url.origin + url.pathname);
    assert.equal(url.searchParams.get("login_hint"), loginHint);
    assert.equal(url.searchParams.get("code_challenge_method"), "S256");
    assert.equal(url.searchParams.get("code_verifier"), null);
    assert.equal(target, redirect);
    challenge = url.searchParams.get("code_challenge")!;
    return target + "?code=sample-code&state=" + url.searchParams.get("state");
  });
  assert.deepEqual(calls, ["/v2.0/.well-known/openid-configuration", "/start", "/redeem", "/oauth2/token"].map(path => authority + path));
  assert.deepEqual(result, { accessToken: "sample-token", aadNonce: "sample-nonce", resource });
});

test("discovery cannot move the token to a different origin, no bearer fallback or reflected secrets", async () => {
  await assert.rejects(authorize(input, signal, async () => Response.json({
    authorization_endpoint: authority + "/start", token_endpoint: "https://example.org/token",
  }), async () => assert.fail()), { code: "internal_error" });
  for (const response of [{ token_type: "Bearer", access_token: "private" }, { error: "invalid_grant", error_description: "echo private-code" }]) {
    await assert.rejects(authorize(input, signal, async (url, init) => {
      if (!init?.method) throw new Error("offline");
      assert.equal(url, authority + "/oauth2/v2.0/token");
      return Response.json(response);
    }, async (address, target) => target + "?code=private-code&state=" + new URL(address).searchParams.get("state")),
    (e: RpcError) => e.code === "internal_error" && !JSON.stringify(e.toObject()).includes("private"));
  }
});

test("ineligible daemon withholds only Entra and sends even error replies outside compression", {
  skip: powershellPath() !== undefined,
}, async () => {
  const home = tmpHome();
  const daemon = await startDaemon(home);
  try {
    const client = await TestClient.connect(daemon.socketPath);
    try {
      const init = await client.initialize("c_test", "test-host", false, [], ["deflate"]);
      assert.equal(init.compression, "deflate");
      assert.ok(init.features.includes("remoteDesktop"));
      assert.ok(!init.features.includes("entraSignIn"));
      await assert.rejects(client.request("desktop/entraSignIn", input), { code: "entra_not_eligible" });
      assert.ok(Buffer.concat(client.rawIn).includes('"entra_not_eligible"'));
    } finally {
      await client.close();
    }
  } finally {
    await daemon.stop("test");
    rmSync(home, { recursive: true, force: true });
  }
});

//! Microsoft Entra sign-in for RDP (RDS AAD Auth, MS-RDPBCGR 5.4.5.4.1).
//!
//! A host that is Entra joined accepts `PROTOCOL_RDSAAD`: no password and no NTLM. The client
//! holds a proof-of-possession key, gets an access token bound to it for the host's
//! `ms-device-service://termsrv.wvd.microsoft.com/...` resource, and answers the server's nonce
//! with an assertion signed by that key.
//!
//! This module builds the authorization request (PKCE), the token request's form, and the signed
//! assertion. It makes no HTTP request itself: the caller decides where the sign-in and the code
//! redemption happen (for a managed machine, in its own browser and from its own network). The
//! private key never leaves the process that made it.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use picky::hash::HashAlgorithm;
use picky::jose::jwk::Jwk;
use picky::jose::jws::{Jws, JwsAlg};
use picky::key::PrivateKey;
use serde_json::{Value, json};

/// The public client the Remote Desktop clients sign in with (as FreeRDP's `/sec:aad`).
pub const CLIENT_ID: &str = "a85cf173-4192-42f8-81fa-777a763e6e2c";
pub const AUTHORITY: &str = "https://login.microsoftonline.com/common";

/// The redirect this public client has registered: the Microsoft "out-of-band" page, which shows
/// the result in its own URL rather than calling back a local server. The browser stops there
/// with `?code=…` in the address bar, and the caller reports that URL back (as FreeRDP does with
/// its embedded webview; `http://localhost` is not registered on this client).
pub const NATIVE_CLIENT_REDIRECT: &str = "https://login.microsoftonline.com/common/oauth2/nativeclient";

/// The resource for a host, by the name the server expects (its computer name).
pub fn resource_for_name(host: &str) -> String {
    format!("ms-device-service://termsrv.wvd.microsoft.com/name/{host}")
}

/// The scope to ask for on `resource`.
pub fn scope(resource: &str) -> String {
    format!("{resource}/user_impersonation")
}

/// The key the access token is bound to.
pub struct PopKey {
    private: PrivateKey,
    jwk: Value,
    kid: String,
}

impl fmt::Debug for PopKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PopKey").field("kid", &self.kid).finish_non_exhaustive()
    }
}

impl PopKey {
    /// A fresh RSA-2048 key (tens to hundreds of milliseconds: not on the UI thread).
    pub fn generate() -> Result<Self, String> {
        let private = PrivateKey::generate_rsa(2048).map_err(|e| format!("The sign-in key could not be made: {e}"))?;
        let public = private.to_public_key().map_err(|e| e.to_string())?;
        let jwk = serde_json::to_value(Jwk::from_public_key(&public).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let (Some(e), Some(n)) = (jwk.get("e").and_then(Value::as_str), jwk.get("n").and_then(Value::as_str)) else {
            return Err("The sign-in key has no RSA parameters".into());
        };
        // RFC 7638 thumbprint: the required members in lexicographic order, no whitespace.
        let kid = URL_SAFE_NO_PAD.encode(HashAlgorithm::SHA2_256.digest(format!(r#"{{"e":"{e}","kty":"RSA","n":"{n}"}}"#).as_bytes()));
        Ok(Self { private, jwk, kid })
    }

    /// `req_cnf` for the token request: which key the token is for.
    pub fn req_cnf(&self) -> String {
        URL_SAFE_NO_PAD.encode(json!({ "kid": self.kid }).to_string())
    }

    /// The assertion that answers the server's nonce.
    pub(crate) fn assertion(&self, login: &EntraLogin, server_nonce: &str) -> Result<String, String> {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
        let mut jwk = self.jwk.clone();
        if let Some(o) = jwk.as_object_mut() {
            o.insert("alg".into(), Value::String("RS256".into()));
        }
        let claims = json!({
            "ts": ts.to_string(),
            "at": login.access_token,
            "u": login.resource,
            "nonce": server_nonce,
            "cnf": { "jwk": jwk },
            "client_claims": json!({ "aad_nonce": login.aad_nonce }).to_string(),
        });
        let mut jws = Jws::new(JwsAlg::RS256, claims.to_string().into_bytes());
        jws.header.kid = Some(self.req_cnf());
        jws.encode(&self.private).map_err(|e| format!("The sign-in could not be signed: {e}"))
    }
}

/// An authorization request in progress: open [`Authorization::url`] in a browser, then redeem
/// the code it returns with [`Authorization::token_form`].
#[derive(Clone)]
pub struct Authorization {
    pub url: String,
    pub state: String,
    verifier: String,
    redirect_uri: String,
    scope: String,
}

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorization").field("redirect_uri", &self.redirect_uri).field("scope", &self.scope).finish_non_exhaustive()
    }
}

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    s.finish()
}

impl Authorization {
    /// `login_hint` pre-fills the account, when known.
    pub fn begin(resource: &str, redirect_uri: &str, login_hint: Option<&str>) -> Result<Self, String> {
        let state = random()?;
        let verifier = random()?;
        let challenge = URL_SAFE_NO_PAD.encode(HashAlgorithm::SHA2_256.digest(verifier.as_bytes()));
        let scope = scope(resource);
        let mut pairs = vec![
            ("client_id", CLIENT_ID),
            ("response_type", "code"),
            ("response_mode", "query"),
            ("scope", scope.as_str()),
            ("redirect_uri", redirect_uri),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ];
        if let Some(hint) = login_hint {
            pairs.push(("login_hint", hint));
        }
        let url = format!("{AUTHORITY}/oauth2/v2.0/authorize?{}", form(&pairs));
        Ok(Self { url, state, verifier, redirect_uri: redirect_uri.to_owned(), scope })
    }

    /// The body for `POST {AUTHORITY}/oauth2/v2.0/token`, redeeming `code` for a token bound
    /// to `key`.
    pub fn token_form(&self, code: &str, key: &PopKey) -> String {
        form(&[
            ("client_id", CLIENT_ID),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("scope", &self.scope),
            ("req_cnf", &key.req_cnf()),
            ("redirect_uri", &self.redirect_uri),
            ("code_verifier", &self.verifier),
        ])
    }
}

/// The body for `POST {AUTHORITY}/oauth2/token` that returns an AAD nonce (`{"Nonce": …}`).
pub const NONCE_FORM: &str = "grant_type=srv_challenge";

/// What the session signs in with.
pub struct EntraLogin {
    pub access_token: String,
    pub resource: String,
    pub aad_nonce: String,
    pub key: PopKey,
}

impl fmt::Debug for EntraLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraLogin").field("resource", &self.resource).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authorization_asks_for_the_hosts_rdp_scope_with_pkce() {
        let a = Authorization::begin(&resource_for_name("WORKSTATION-7"), "http://localhost:53917/", None).unwrap();
        let url = url::Url::parse(&a.url).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["scope"], "ms-device-service://termsrv.wvd.microsoft.com/name/WORKSTATION-7/user_impersonation");
        assert_eq!(q["client_id"], CLIENT_ID);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["state"], a.state);
        assert_ne!(q["code_challenge"], a.verifier, "the verifier itself is never sent");
    }

    #[test]
    fn the_assertion_is_signed_and_carries_the_nonces() {
        let key = PopKey::generate().unwrap();
        let req_cnf: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(key.req_cnf()).unwrap()).unwrap();
        assert_eq!(req_cnf["kid"], key.kid);
        let login = EntraLogin { access_token: "at".into(), resource: resource_for_name("h"), aad_nonce: "aad".into(), key: PopKey::generate().unwrap() };
        let jws = key.assertion(&login, "server").unwrap();
        let parts: Vec<&str> = jws.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["nonce"], "server");
        assert_eq!(claims["at"], "at");
        assert_eq!(claims["client_claims"], r#"{"aad_nonce":"aad"}"#);
        assert_eq!(claims["cnf"]["jwk"]["alg"], "RS256");
    }
}

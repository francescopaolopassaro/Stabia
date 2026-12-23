//! Entra ID tokens: an app's own, an agent identity made from a blueprint, and an agent's user.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use sha2::Digest;

use super::Settings;

const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
const EXCHANGE: &str = "api://AzureADTokenExchange/.default";

static CACHE: Lazy<Mutex<HashMap<String, (String, Instant)>>> = Lazy::new(Default::default);

fn endpoint(tenant: &str) -> Result<String, String> {
    if tenant.is_empty() || !tenant.chars().all(|c| c.is_ascii_alphanumeric() || "-.".contains(c)) {
        return Err("the tenant id is not a GUID or a domain".into());
    }
    Ok(format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"))
}

async fn ask(tenant: &str, form: Vec<(&str, String)>) -> Result<(String, u64), String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let answer = client.post(endpoint(tenant)?).form(&form).send().await.map_err(|e| format!("Entra ID: {e}"))?;
    let status = answer.status();
    let body: Value = answer.json().await.map_err(|e| format!("Entra ID: {e}"))?;
    match body["access_token"].as_str() {
        Some(token) => Ok((token.to_string(), body["expires_in"].as_u64().unwrap_or(3600))),
        None => Err(format!(
            "Entra ID refused ({status}): {}",
            body["error_description"].as_str().or(body["error"].as_str()).unwrap_or("no token").lines().next().unwrap_or_default()
        )),
    }
}

/// The private key in PEM and the certificate in DER, from a `.pfx` or a `.pem` holding both.
fn key_and_certificate(path: &str, password: &str) -> Result<(String, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let base64 = base64::engine::general_purpose::STANDARD;
    let text = String::from_utf8_lossy(&bytes);
    if text.contains("-----BEGIN") {
        let mut key = None;
        let mut certificate = None;
        for block in text.split("-----BEGIN ").skip(1) {
            let Some((label, rest)) = block.split_once("-----") else { continue };
            let Some((body, _)) = rest.split_once("-----END") else { continue };
            if label.ends_with("PRIVATE KEY") {
                key = Some(format!("-----BEGIN {label}-----{body}-----END {label}-----\n"));
            } else if label == "CERTIFICATE" && certificate.is_none() {
                certificate = base64.decode(body.split_whitespace().collect::<String>()).ok();
            }
        }
        return key.zip(certificate).ok_or_else(|| format!("{path}: a PEM needs the private key and the certificate"));
    }
    let store = p12_keystore::KeyStore::from_pkcs12(&bytes, password).map_err(|e| format!("{path}: {e}"))?;
    let (_, chain) = store.private_key_chain().ok_or_else(|| format!("{path}: no private key in it"))?;
    let certificate = chain.chain().first().ok_or_else(|| format!("{path}: no certificate in it"))?.as_der().to_vec();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", base64.encode(chain.key()));
    Ok((pem, certificate))
}

fn assertion(settings: &Settings) -> Result<String, String> {
    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    let (key, certificate) = key_and_certificate(&settings.certificate, &settings.certificate_password)?;
    let mut header = Header::new(Algorithm::RS256);
    header.x5t = Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha1::Sha1::digest(&certificate)));
    let now = chrono::Utc::now().timestamp();
    let claims = json!({
        "aud": endpoint(&settings.tenant_id)?, "iss": settings.client_id, "sub": settings.client_id,
        "jti": uuid::Uuid::new_v4().to_string(), "nbf": now - 60, "exp": now + 600,
    });
    let key = EncodingKey::from_rsa_pem(key.as_bytes()).map_err(|e| format!("the private key: {e}"))?;
    jsonwebtoken::encode(&header, &claims, &key).map_err(|e| format!("signing: {e}"))
}

/// The request of the app itself, with its secret or its certificate.
fn own(settings: &Settings, scope: &str) -> Result<Vec<(&'static str, String)>, String> {
    let mut form = vec![
        ("client_id", settings.client_id.clone()),
        ("scope", scope.to_string()),
        ("grant_type", "client_credentials".to_string()),
    ];
    if !settings.certificate.is_empty() {
        form.push(("client_assertion_type", ASSERTION_TYPE.into()));
        form.push(("client_assertion", assertion(settings)?));
    } else if !settings.client_secret.is_empty() {
        form.push(("client_secret", settings.client_secret.clone()));
    } else {
        return Err("no client secret or certificate".into());
    }
    Ok(form)
}

/// The blueprint's exchange token for one of its agent identities.
async fn blueprint_exchange(settings: &Settings, instance: &str) -> Result<String, String> {
    let mut form = own(settings, EXCHANGE)?;
    form.push(("fmi_path", instance.to_string()));
    Ok(ask(&settings.tenant_id, form).await?.0)
}

fn as_instance(instance: &str, scope: &str, exchange: String) -> Vec<(&'static str, String)> {
    vec![
        ("client_id", instance.to_string()),
        ("scope", scope.to_string()),
        ("grant_type", "client_credentials".to_string()),
        ("client_assertion_type", ASSERTION_TYPE.into()),
        ("client_assertion", exchange),
    ]
}

async fn cached<F>(key: String, make: F) -> Result<String, String>
where
    F: std::future::Future<Output = Result<(String, u64), String>>,
{
    if let Some((token, until)) = CACHE.lock().ok().and_then(|c| c.get(&key).cloned()) {
        if Instant::now() < until {
            return Ok(token);
        }
    }
    let (token, seconds) = make.await?;
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key, (token.clone(), Instant::now() + Duration::from_secs(seconds.saturating_sub(300))));
    }
    Ok(token)
}

/// A token for `scope`. When the configured client is a blueprint and the agent another
/// identity, the agent's own token is got through the blueprint.
pub async fn token(settings: &Settings, scope: &str) -> Result<String, String> {
    let blueprint = settings.client_id == settings.blueprint_id && !settings.agent_id.is_empty() && settings.agent_id != settings.client_id;
    let key = format!("{}|{}|{}|{scope}", settings.tenant_id, settings.client_id, if blueprint { &settings.agent_id } else { "" });
    cached(key, async {
        if blueprint {
            let exchange = blueprint_exchange(settings, &settings.agent_id).await?;
            ask(&settings.tenant_id, as_instance(&settings.agent_id, scope, exchange)).await
        } else {
            ask(&settings.tenant_id, own(settings, scope)?).await
        }
    })
    .await
}

/// A token as the agent's own user, to answer what was addressed to it.
pub async fn agent_user_token(settings: &Settings, tenant: &str, instance: &str, user: &str, scope: &str) -> Result<String, String> {
    let settings = Settings { tenant_id: tenant.to_string(), ..settings.clone() };
    cached(format!("{tenant}|{instance}|{user}|{scope}"), async {
        let exchange = blueprint_exchange(&settings, instance).await?;
        let (second, _) = ask(tenant, as_instance(instance, EXCHANGE, exchange.clone())).await?;
        let mut form = as_instance(instance, scope, exchange);
        form.retain(|(name, _)| *name != "grant_type");
        form.push(("grant_type", "user_fic".into()));
        form.push(("user_id", user.to_string()));
        form.push(("user_federated_identity_credential", second));
        ask(tenant, form).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_carry_a_secret_and_tenants_cannot_leave_the_address() {
        let s = Settings { client_id: "c".into(), client_secret: "s".into(), ..Default::default() };
        let form = own(&s, "x/.default").unwrap();
        assert!(form.contains(&("client_secret", "s".into())) && form.contains(&("grant_type", "client_credentials".into())));
        assert!(endpoint("a/../b").is_err() && endpoint("contoso.onmicrosoft.com").is_ok());
    }
}

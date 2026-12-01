use crate::{App, model::Cognito};
use anyhow::{Context, Result, ensure};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Identity {
    pub subject: String,
    pub administrator: bool,
}

#[derive(Default)]
pub struct Keys {
    cache: Mutex<Option<(String, JwkSet, Instant)>>,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    token_use: String,
    client_id: String,
    scope: String,
    #[serde(default, rename = "cognito:groups")]
    groups: Vec<String>,
}

impl Keys {
    pub async fn verify(
        &self,
        client: &reqwest::Client,
        config: &Cognito,
        token: &str,
    ) -> Result<Identity> {
        ensure!(token.len() <= 16384, "Token is too large");
        let header = decode_header(token)?;
        ensure!(
            header.alg == Algorithm::RS256,
            "Only Cognito RS256 access tokens are accepted"
        );
        let kid = header.kid.context("Missing signing key identifier")?;
        let mut cache = self.cache.lock().await;
        let known = cache.as_ref().is_some_and(|(issuer, keys, when)| {
            issuer == &config.issuer
                && when.elapsed() < Duration::from_secs(3600)
                && keys.find(&kid).is_some()
        });
        if !known {
            let recently_refreshed = cache.as_ref().is_some_and(|(issuer, _, when)| {
                issuer == &config.issuer && when.elapsed() < Duration::from_secs(10)
            });
            ensure!(
                !recently_refreshed,
                "Unknown signing key; retry after key refresh interval"
            );
            let response = client
                .get(format!(
                    "{}/.well-known/jwks.json",
                    config.issuer.trim_end_matches('/')
                ))
                .timeout(Duration::from_secs(10))
                .send()
                .await?
                .error_for_status()?;
            let bytes = crate::bounded_response(response, 128 * 1024).await?;
            *cache = Some((
                config.issuer.clone(),
                serde_json::from_slice(&bytes)?,
                Instant::now(),
            ));
        }
        let jwk = cache
            .as_ref()
            .unwrap()
            .1
            .find(&kid)
            .context("Unknown signing key")?;
        let key = DecodingKey::from_jwk(jwk)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[&config.issuer]);
        validation.validate_aud = false;
        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        validation.leeway = 30;
        let claims = decode::<Claims>(token, &key, &validation)?.claims;
        ensure!(
            claims.token_use == "access" && claims.client_id == config.client_id,
            "Wrong token purpose or client"
        );
        ensure!(
            claims
                .scope
                .split_whitespace()
                .any(|s| s == config.api_scope),
            "Missing API scope"
        );
        ensure!(!claims.sub.is_empty(), "Missing subject");
        Ok(Identity {
            subject: claims.sub,
            administrator: claims.groups.contains(&config.admin_group),
        })
    }
}

pub async fn guard(State(app): State<Arc<App>>, mut request: Request, next: Next) -> Response {
    let identity = if app.demo || app.local_test {
        Ok(Identity {
            subject: if app.local_test {
                "local-single-instance-test"
            } else {
                "local-demo"
            }
            .into(),
            administrator: true,
        })
    } else {
        let config = app.config.read().await.cognito.clone();
        let token = request
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        match token {
            Some(token) => app.keys.verify(&app.client, &config, token).await,
            None => Err(anyhow::anyhow!("Access token required")),
        }
    };
    match identity {
        Ok(identity)=>{request.extensions_mut().insert(identity);next.run(request).await},
        Err(_)=>(StatusCode::UNAUTHORIZED,axum::Json(serde_json::json!({"error":"Sign in with a valid Cognito access token for this application"}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rejects_wrong_algorithm_before_fetching_keys() {
        let token = jsonwebtoken::encode(
            &jsonwebtoken::Header::default(),
            &serde_json::json!({"sub":"x"}),
            &jsonwebtoken::EncodingKey::from_secret(b"secret"),
        )
        .unwrap();
        let error = Keys::default()
            .verify(&reqwest::Client::new(), &Cognito::default(), &token)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("RS256"));
    }
    #[tokio::test]
    async fn signed_tokens_enforce_expiry_issuer_client_purpose_scopes_and_roles() {
        use base64::Engine;
        use rsa::{pkcs8::EncodePrivateKey, traits::PublicKeyParts};
        let private = rsa::RsaPrivateKey::new(&mut rand::thread_rng(), 2048).unwrap();
        let public = rsa::RsaPublicKey::from(&private);
        let jwks:JwkSet=serde_json::from_value(serde_json::json!({"keys":[{"kty":"RSA","kid":"test-key","alg":"RS256","use":"sig","n":base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),"e":base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public.e().to_bytes_be())}]})).unwrap();
        let config = Cognito {
            issuer: "https://cognito-idp.us-east-1.amazonaws.com/test".into(),
            client_id: "client".into(),
            api_scope: "infra-api/read".into(),
            admin_group: "admins".into(),
            ..Cognito::default()
        };
        let keys = Keys::default();
        *keys.cache.lock().await = Some((config.issuer.clone(), jwks, Instant::now()));
        let pem = private.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let encoding = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
        let mut header = jsonwebtoken::Header::new(Algorithm::RS256);
        header.kid = Some("test-key".into());
        let valid = serde_json::json!({"sub":"operator","iss":config.issuer,"exp":crate::model::now()+3600,"token_use":"access","client_id":"client","scope":"infra-api/read","cognito:groups":["admins"]});
        let client = reqwest::Client::new();
        let token = jsonwebtoken::encode(&header, &valid, &encoding).unwrap();
        assert!(
            keys.verify(&client, &config, &token)
                .await
                .unwrap()
                .administrator
        );
        for (field, value) in [
            ("exp", serde_json::json!(crate::model::now() - 3600)),
            ("iss", serde_json::json!("wrong-issuer")),
            ("client_id", serde_json::json!("wrong-client")),
            ("token_use", serde_json::json!("id")),
            ("scope", serde_json::json!("openid")),
        ] {
            let mut claims = valid.clone();
            claims[field] = value;
            let token = jsonwebtoken::encode(&header, &claims, &encoding).unwrap();
            assert!(
                keys.verify(&client, &config, &token).await.is_err(),
                "Accepted invalid {field}"
            );
        }
        let mut viewer = valid;
        viewer["cognito:groups"] = serde_json::json!([]);
        let token = jsonwebtoken::encode(&header, &viewer, &encoding).unwrap();
        assert!(
            !keys
                .verify(&client, &config, &token)
                .await
                .unwrap()
                .administrator
        );
    }
}

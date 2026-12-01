use worker::{Env, Request, Response, Result};

#[derive(Clone, Copy)]
pub(crate) enum AnonymousAccess {
  Deny,
  AllowIfSqlEnabled,
}

#[derive(Clone, Copy)]
pub(crate) enum AuthErrorFormat {
  PlainText,
  Json,
}

pub(crate) fn extract_bearer_token(header: &str) -> Option<&str> {
  let (scheme, rest) = header.trim().split_once(' ')?;
  scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim())
}

pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
  let (a, b) = (a.as_bytes(), b.as_bytes());
  let mut diff = a.len() ^ b.len();
  for (&x, &y) in a.iter().zip(b.iter()) {
    diff |= usize::from(x ^ y);
  }
  diff == 0
}

pub(crate) fn require_admin(req: &Request, env: &Env, anonymous: AnonymousAccess, error_format: AuthErrorFormat) -> Result<Option<Response>> {
  let admin_key = env.secret("WORKER_ADMIN_KEY").map(|s| s.to_string()).or_else(|_| env.var("WORKER_ADMIN_KEY").map(|v| v.to_string())).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());

  let allow_anonymous_sql = matches!(anonymous, AnonymousAccess::AllowIfSqlEnabled);
  let is_test = env.var("WORKER_TEST_NOW").is_ok() || (allow_anonymous_sql && env.var("WORKER_ALLOW_ANONYMOUS_SQL").is_ok_and(|v| v.to_string() == "true"));

  match admin_key {
    Some(expected_key) => {
      let auth_header = req.headers().get("Authorization").ok().flatten();
      let bearer_matches = auth_header.as_deref().and_then(extract_bearer_token).is_some_and(|token| constant_time_eq(token, &expected_key));
      let x_admin_key = req.headers().get("X-Admin-Key").ok().flatten();
      let x_key_matches = x_admin_key.as_deref().map(str::trim).is_some_and(|key| constant_time_eq(key, &expected_key));

      if !bearer_matches && !x_key_matches {
        let resp = match error_format {
          AuthErrorFormat::Json => crate::json_error(401, "Unauthorized")?,
          AuthErrorFormat::PlainText => Response::error("Unauthorized", 401)?,
        };
        return Ok(Some(resp));
      }
      Ok(None)
    }
    None if !is_test => {
      let message = "Forbidden: WORKER_ADMIN_KEY is not configured";
      let resp = match error_format {
        AuthErrorFormat::Json => crate::json_error(403, message)?,
        AuthErrorFormat::PlainText => Response::error(message, 403)?,
      };
      Ok(Some(resp))
    }
    None => Ok(None),
  }
}

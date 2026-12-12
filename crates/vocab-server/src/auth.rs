use std::sync::Arc;

use tonic::{Request, Status};

/// The bearer tokens a calling service may present. Several are accepted so a token can be
/// rotated without a coordinated restart of every caller.
#[derive(Clone)]
pub struct AuthTokens(Arc<[String]>);

impl AuthTokens {
    /// Parses a comma-separated list. Returns `None` when it holds no non-empty token, so the
    /// server can refuse to start rather than run open.
    pub fn parse(list: &str) -> Option<Self> {
        let tokens: Vec<String> = list
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect();
        (!tokens.is_empty()).then(|| Self(tokens.into()))
    }

    pub(crate) fn check(&self, request: Request<()>) -> Result<Request<()>, Status> {
        let presented = request
            .metadata()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        match presented {
            Some(p)
                if self
                    .0
                    .iter()
                    .any(|t| constant_time_eq(t.as_bytes(), p.as_bytes())) =>
            {
                Ok(request)
            }
            _ => Err(Status::unauthenticated("missing or invalid bearer token")),
        }
    }
}

/// Compares without an early exit on the first differing byte, so timing does not leak a prefix.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_lists_without_a_token() {
        assert!(AuthTokens::parse("").is_none());
        assert!(AuthTokens::parse(" , ,").is_none());
        assert_eq!(AuthTokens::parse("a, b ,").unwrap().0.len(), 2);
    }
}

use super::{PackError, invalid, valid_alias};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Only named UTF-8 parameters can vary. The Host owns URL construction.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueryPolicy {
    #[serde(default)]
    fixed: BTreeMap<String, String>,
    parameters: BTreeMap<String, Parameter>,
    pub max_response_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    #[serde(rename = "type")]
    kind: Kind,
    max_bytes: usize,
    required: bool,
    #[serde(default)]
    choices: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Utf8,
    Integer,
}

impl Parameter {
    fn accepts(&self, value: &str) -> bool {
        !value.trim().is_empty()
            && value.len() <= self.max_bytes
            && !value.chars().any(char::is_control)
            && (self.choices.is_empty() || self.choices.contains(value))
            && match self.kind {
                Kind::Utf8 => true,
                Kind::Integer => value.parse::<i64>().is_ok_and(|n| n.to_string() == value),
            }
    }
}

impl QueryPolicy {
    pub(super) fn validate(&self) -> Result<(), PackError> {
        if self.parameters.is_empty()
            || self.fixed.len() + self.parameters.len() > 16
            || !(1..=1024 * 1024).contains(&self.max_response_bytes)
            || self
                .fixed
                .keys()
                .chain(self.parameters.keys())
                .any(|key| !valid_alias(key) || key.len() > 64)
            || self
                .fixed
                .values()
                .any(|s| s.len() > 512 || s.chars().any(char::is_control))
            || self.parameters.iter().any(|(key, p)| {
                self.fixed.contains_key(key)
                    || !(1..=1024).contains(&p.max_bytes)
                    || p.choices.iter().any(|v| !p.accepts(v))
            })
        {
            return Err(invalid("invalid HTTPS query policy"));
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn digest(&self) -> String {
        super::sha256_hex(&serde_json::to_vec(self).expect("sorted query policy is serializable"))
    }

    pub fn build_url<'a>(
        &self,
        base: &str,
        fields: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<String, PackError> {
        self.validate()?;
        let mut url = super::validate_destination(base, super::HttpScheme::Https)?;
        if url.query().is_some() {
            return Err(invalid("query terminal URL already contains parameters"));
        }
        let mut seen = BTreeSet::new();
        for (key, value) in fields {
            if !seen.insert(key) || !self.parameters.get(key).is_some_and(|p| p.accepts(value)) {
                return Err(invalid("unexpected, duplicate or invalid HTTPS parameter"));
            }
            url.query_pairs_mut().append_pair(key, value);
        }
        if self
            .parameters
            .iter()
            .any(|(key, p)| p.required && !seen.contains(key.as_str()))
        {
            return Err(invalid("missing HTTPS query parameter"));
        }
        url.query_pairs_mut().extend_pairs(&self.fixed);
        Ok(url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_fields_are_data_and_never_override_signed_authority_or_parameters() {
        let policy: QueryPolicy = toml::from_str(
            r#"
max_response_bytes=65536
fixed={page="1"}
parameters={q={type="utf8",required=true,max_bytes=24}}
"#,
        )
        .unwrap();
        let base = "https://search.example.org/web";
        let good = policy
            .build_url(base, [("q", "\u{5317}\u{4eac}&page=9#")])
            .unwrap();
        assert_eq!(
            good,
            "https://search.example.org/web?q=%E5%8C%97%E4%BA%AC%26page%3D9%23&page=1"
        );
        for bad in [
            vec![],
            vec![("q", "")],
            vec![("q", "a"), ("q", "b")],
            vec![("page", "3")],
            vec![("other", "x")],
            vec![("q", "1234567890123456789012345")],
        ] {
            assert!(policy.build_url(base, bad).is_err());
        }
        assert!(
            policy
                .build_url("https://example.org/?a=b", [("q", "x")])
                .is_err()
        );
        assert!(
            policy
                .build_url("https://127.0.0.1/web", [("q", "x")])
                .is_err()
        );
    }
}

//! Pairing links: one-time codes a client trades for a session (`PairingGrantStore`,
//! `persistence/AuthPairingLinks.ts`).

use rusqlite::OptionalExtension;
use serde_json::json;

use super::{Access, Error, iso};

/// `PAIRING_CODE_ALPHABET` and `PAIRING_CODE_LENGTH`: no 0, 1, I or O.
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const CODE_LENGTH: usize = 12;
/// `DEFAULT_ONE_TIME_TOKEN_TTL_MINUTES`.
pub const DEFAULT_TTL_MS: i64 = 5 * 60 * 1000;
/// The subject of a pairing link a person makes (`PAIRING_LINK_SUBJECT`).
pub const SUBJECT: &str = "one-time-token";
/// `MCP_APPROVAL_SUBJECT_PREFIX`: codes only MCP sign-in approval may spend.
const MCP_APPROVAL_PREFIX: &str = "mcp-approval:";

/// A link just made.
#[derive(Debug, Clone)]
pub struct Link {
    pub id: String,
    pub credential: String,
    pub label: Option<String>,
    pub scopes: Vec<String>,
    pub expires_at_ms: i64,
}

/// What spending a code grants (`BootstrapGrant`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub method: String,
    pub subject: String,
    pub scopes: Vec<String>,
    pub label: Option<String>,
}

/// Why a code was not spent.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Unknown, spent, revoked, expired, or bound to another key: `invalid_credential`.
    Invalid,
    /// The link grants none of the scopes asked for: `scope_not_granted`.
    ScopeNotGranted,
    /// A T3 Connect device waits for approval: `connect_approval_pending`.
    ApprovalPending,
}

/// A new code: `CODE_LENGTH` letters of the alphabet from random bytes. The alphabet has 32
/// letters, so every byte maps evenly and none is rejected.
fn new_code() -> std::io::Result<String> {
    let bytes = super::secrets::random(CODE_LENGTH)?;
    Ok(bytes
        .iter()
        .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
        .collect())
}

/// How a code is looked up: one in the issued format, typed in groups or lower case, is
/// compacted and upper-cased; any other text is looked up as it is.
fn normalize(credential: &str) -> String {
    let compact: String = credential
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let issued = compact.chars().count() == CODE_LENGTH
        && compact
            .bytes()
            .all(|byte| ALPHABET.contains(&byte.to_ascii_uppercase()));
    if issued {
        compact.to_ascii_uppercase()
    } else {
        credential.to_owned()
    }
}

fn parse_scopes(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

impl Access {
    /// `issueOneTimeToken`: a code that grants `scopes` to `subject` until `ttl_ms` passes.
    pub fn create_link(
        &self,
        scopes: &[String],
        label: Option<&str>,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<Link, Error> {
        let id = uuid::Uuid::new_v4().to_string();
        let credential = new_code()?;
        let expires_at_ms = now_ms + ttl_ms;
        self.db.write(|transaction| {
            transaction.execute(
                "INSERT INTO auth_pairing_links (id, credential, method, scopes, subject, label, \
                 proof_key_thumbprint, requires_connect_approval, created_at, expires_at, \
                 consumed_at, revoked_at) \
                 VALUES (?1, ?2, 'one-time-token', ?3, ?4, ?5, NULL, 0, ?6, ?7, NULL, NULL)",
                rusqlite::params![
                    id,
                    credential,
                    json!(scopes).to_string(),
                    SUBJECT,
                    label,
                    iso(now_ms),
                    iso(expires_at_ms),
                ],
            )
        })?;
        Ok(Link {
            id,
            credential,
            label: label.map(str::to_owned),
            scopes: scopes.to_vec(),
            expires_at_ms,
        })
    }

    /// `PairingGrantStore.consume`: spends a code for a client holding `proof_key`, when the
    /// link grants one of `requested` (any, when `None`). The scope check is part of the
    /// update, so a refused request never spends a link.
    pub fn consume_link(
        &self,
        credential: &str,
        proof_key: Option<&str>,
        requested: Option<&[String]>,
        now_ms: i64,
    ) -> Result<Result<Grant, Refused>, Error> {
        let credential = normalize(credential);
        let now = iso(now_ms);
        let requested_json = json!(requested.unwrap_or_default()).to_string();
        let spent = self.db.write(|transaction| {
            transaction
                .query_row(
                    "UPDATE auth_pairing_links SET consumed_at = ?1 \
                     WHERE credential = ?2 AND revoked_at IS NULL AND consumed_at IS NULL \
                       AND expires_at > ?1 \
                       AND subject NOT LIKE ?3 \
                       AND (proof_key_thumbprint IS NULL OR proof_key_thumbprint = ?4) \
                       AND (requires_connect_approval = 0 OR proof_key_thumbprint IN \
                            (SELECT proof_key_thumbprint FROM auth_connect_devices)) \
                       AND (?5 OR EXISTS (SELECT 1 FROM json_each(?6) AS requested \
                            WHERE requested.value IN \
                              (SELECT value FROM json_each(auth_pairing_links.scopes)))) \
                     RETURNING method, subject, scopes, label",
                    rusqlite::params![
                        now,
                        credential,
                        format!("{MCP_APPROVAL_PREFIX}%"),
                        proof_key,
                        requested.is_none(),
                        requested_json,
                    ],
                    |row| {
                        Ok(Grant {
                            method: row.get(0)?,
                            subject: row.get(1)?,
                            scopes: parse_scopes(&row.get::<_, String>(2)?),
                            label: row.get(3)?,
                        })
                    },
                )
                .optional()
        })?;
        if let Some(grant) = spent {
            return Ok(Ok(grant));
        }
        // Why it was not spent, for the answer.
        let link = self.db.snapshot(|transaction| {
            transaction
                .query_row(
                    "SELECT scopes, revoked_at IS NOT NULL, consumed_at IS NOT NULL, \
                     expires_at <= ?2, proof_key_thumbprint, requires_connect_approval \
                     FROM auth_pairing_links WHERE credential = ?1",
                    rusqlite::params![credential, now],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, bool>(1)?,
                            row.get::<_, bool>(2)?,
                            row.get::<_, bool>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    },
                )
                .optional()
        })?;
        let Some((scopes, revoked, consumed, expired, key, approval)) = link else {
            return Ok(Err(Refused::Invalid));
        };
        if revoked || consumed || expired || key.is_some_and(|key| Some(key.as_str()) != proof_key)
        {
            return Ok(Err(Refused::Invalid));
        }
        let scopes = parse_scopes(&scopes);
        if requested.is_some_and(|requested| !requested.iter().any(|scope| scopes.contains(scope)))
        {
            return Ok(Err(Refused::ScopeNotGranted));
        }
        if approval == 1 {
            return Ok(Err(Refused::ApprovalPending));
        }
        Ok(Err(Refused::Invalid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_alphabet_and_read_back_typed_in_groups() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), CODE_LENGTH);
        assert!(code.bytes().all(|byte| ALPHABET.contains(&byte)));
        let typed = format!("{}-{} {}", &code[..4], &code[4..8], &code[8..]).to_lowercase();
        assert_eq!(normalize(&typed), code);
        // Text that is not a code is looked up as it is.
        assert_eq!(normalize("mcp-approval:abc"), "mcp-approval:abc");
    }
}

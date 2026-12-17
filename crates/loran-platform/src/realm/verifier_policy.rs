//! Deployment policy assigned to a Realm at creation.
use sqlx::{Executor, Sqlite, SqliteConnection, SqlitePool};

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct VerifierPolicyBinding {
    pub policy_version: String,
    pub policy_digest: Vec<u8>,
}

impl VerifierPolicyBinding {
    pub async fn get<'e>(
        realm: &str,
        db: impl Executor<'e, Database = Sqlite>,
    ) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT policy_version, policy_digest FROM realm_verifier_policy WHERE realm = ?",
        )
        .bind(realm)
        .fetch_optional(db)
        .await
    }

    pub async fn list(db: &SqlitePool) -> sqlx::Result<BTreeMap<String, Self>> {
        let rows = sqlx::query_as::<_, (String, String, Vec<u8>)>(
            "SELECT realm, policy_version, policy_digest FROM realm_verifier_policy",
        )
        .fetch_all(db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(realm, policy_version, policy_digest)| {
                (
                    realm,
                    Self {
                        policy_version,
                        policy_digest,
                    },
                )
            })
            .collect())
    }

    pub(super) async fn insert(
        &self,
        conn: &mut SqliteConnection,
        realm: &str,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO realm_verifier_policy (realm, policy_version, policy_digest) VALUES (?, ?, ?)",
        )
        .bind(realm)
        .bind(&self.policy_version)
        .bind(&self.policy_digest)
        .execute(conn)
        .await?;
        Ok(())
    }
}

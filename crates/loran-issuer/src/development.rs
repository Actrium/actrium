//! Authorization for the reserved development Front namespace. A public key
//! submitted with a registration is evidence, never the trust root.
use actr_protocol::{
    ActrId, ActrType, RegisterAuthMode, RegisterRequest,
    app_profile::{AppProfile, AppStatus, DEVELOPMENT_PUBLISHER, MembershipMode},
    realm_membership::Role,
};
use platform::{aid::AidError, realm::membership::Signer};
use sqlx::SqliteConnection;

fn db_error(err: sqlx::Error) -> AidError {
    AidError::GenerationFailed(err.to_string())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    reference: String,
    pub(crate) public_key: [u8; 32],
    pub deadline: i64,
}

impl Binding {
    async fn load(db: &mut SqliteConnection, realm: &str, ty: &ActrType) -> Result<Self, AidError> {
        let document: Option<String> = sqlx::query_scalar(
            "SELECT p.document FROM realm_profile p JOIN realm r ON p.realm=r.name
             WHERE p.realm=? AND r.status='active' AND r.enabled AND r.expires_at>unixepoch()",
        )
        .bind(realm)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?;
        let profile: AppProfile =
            serde_json::from_str(document.as_deref().ok_or(AidError::PublisherNotVerified)?)
                .map_err(|_| AidError::PublisherNotVerified)?;
        if profile.app.name != realm
            || profile.app.status != AppStatus::Active
            || profile.policy.membership != MembershipMode::InviteOnly
            || ty.publisher != DEVELOPMENT_PUBLISHER
        {
            return Err(AidError::PublisherNotVerified);
        }
        let selection = profile.selection.ok_or(AidError::PublisherNotVerified)?;
        platform::realm::development::check_plan(db, realm, &selection)
            .await
            .map_err(AidError::RealmError)?;
        let front = &selection.packages[&selection.front_package];
        let grant = front.development().ok_or(AidError::PublisherNotVerified)?;
        if front.actr_type().map_err(|_| AidError::InvalidFormat)? != *ty {
            return Err(AidError::PublisherNotVerified);
        }
        Ok(Self {
            reference: selection.front_package.clone(),
            public_key: grant
                .public_bytes()
                .map_err(|_| AidError::PublisherNotVerified)?,
            deadline: grant
                .deadline()
                .map_err(|_| AidError::PublisherNotVerified)?,
        })
    }

    pub async fn registration(
        db: &mut SqliteConnection,
        req: &RegisterRequest,
    ) -> Result<Self, AidError> {
        if req
            .auth_mode
            .is_some_and(|mode| mode != RegisterAuthMode::Package as i32)
        {
            return Err(AidError::PublisherNotVerified);
        }
        let binding = Self::load(db, &req.realm, &req.actr_type).await?;
        if req.signing_public_key.as_deref() != Some(binding.public_key.as_slice()) {
            return Err(AidError::PublisherNotVerified);
        }
        Ok(binding)
    }

    pub async fn record(
        &self,
        db: &mut SqliteConnection,
        req: &RegisterRequest,
        serial: i64,
        signer: &Signer,
    ) -> Result<(), AidError> {
        if signer.role != Role::Owner
            || signer.realm != req.realm
            || Self::registration(db, req).await? != *self
        {
            return Err(AidError::PublisherNotVerified);
        }
        sqlx::query("INSERT INTO issued_development_front(realm,serial_number,front_ref,public_key,expires_at) VALUES(?,?,?,?,?)")
            .bind(&req.realm).bind(serial).bind(&self.reference).bind(self.public_key.as_slice()).bind(self.deadline)
            .execute(db).await.map_err(db_error)?;
        Ok(())
    }

    /// Renewal has no manifest. Revalidate the exact key and reference that
    /// authenticated the original registration, even during receipt replay.
    pub async fn recheck(
        db: &mut SqliteConnection,
        id: &ActrId,
        ty: &ActrType,
        signer: &Signer,
    ) -> Result<u64, AidError> {
        if signer.role != Role::Owner || signer.realm != id.realm {
            return Err(AidError::PublisherNotVerified);
        }
        let binding = Self::load(db, &id.realm, ty).await?;
        let bound: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM issued_development_front WHERE realm=? AND serial_number=?
             AND front_ref=? AND public_key=? AND expires_at=? AND expires_at>unixepoch())",
        )
        .bind(&id.realm)
        .bind(id.serial_number as i64)
        .bind(binding.reference)
        .bind(binding.public_key.as_slice())
        .bind(binding.deadline)
        .fetch_one(db)
        .await
        .map_err(db_error)?;
        if !bound {
            return Err(AidError::PublisherNotVerified);
        }
        Ok(binding.deadline as u64)
    }
}

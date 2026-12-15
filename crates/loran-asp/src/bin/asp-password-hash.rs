use std::io::{self, Read};

use anyhow::{Result, anyhow, ensure};
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use uuid::Uuid;

fn main() -> Result<()> {
    let mut password = String::new();
    io::stdin().take(1025).read_to_string(&mut password)?;
    let password = password.trim_end_matches(['\n', '\r']);
    ensure!(
        (12..=1024).contains(&password.len()),
        "password must be between 12 and 1024 bytes"
    );
    let salt =
        SaltString::encode_b64(Uuid::new_v4().as_bytes()).map_err(|error| anyhow!("{error}"))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| anyhow!("{error}"))?;
    println!("{hash}");
    Ok(())
}

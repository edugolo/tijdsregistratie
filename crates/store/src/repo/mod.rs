//! Repository: typed access to the database. Personal data is encrypted and decrypted here.

pub mod activity;
pub mod api_key;
pub mod audit;
pub mod clock_note;
pub mod contract;
pub mod contract_type;
pub mod correction;
pub mod day_off;
pub mod email_verification;
pub mod enrollment;
pub mod export_batch;
pub mod export_profile;
pub mod impersonation;
pub mod location_purge;
pub mod message;
pub mod org_config;
pub mod passkey;
pub mod person;
pub mod push;
pub mod role;
pub mod settings;
pub mod setup;
pub mod site;
pub mod site_group;
pub mod steering_group;
#[cfg(test)]
mod tests;
pub mod time_event;
pub mod time_kind;
pub mod validation;

/// Repository errors. None of the variants carries personal data.
#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("crypto error: {0}")]
    Crypto(#[from] crypto::CryptoError),
    #[error("not found")]
    NotFound,
    /// Another row already has this value (a unique index was violated). The transaction of the
    /// failed statement is aborted: the caller rolls back and answers with a conflict.
    #[error("duplicate {0}")]
    Taken(&'static str),
    /// A stored value is not one this code knows (a kind, a policy, ...).
    #[error("invalid stored value for {0}")]
    InvalidValue(&'static str),
    /// A caller asked for something the function never does: a programming error above it.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
}

pub type Result<T> = std::result::Result<T, RepoError>;

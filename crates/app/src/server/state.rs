//! Shared application state, available to server functions via a request extension.

use std::sync::Arc;

use crypto::{BlindIndexKey, DataKeys};
use sqlx::PgPool;
use webauthn_rs::{Webauthn, WebauthnBuilder, prelude::Url};

use super::config::AppConfig;
use super::geocode::Geocoder;
use super::push::{AppTransport, PushService, Sender};

const RP_NAME: &str = "Tijdsregistratie";

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub webauthn: Arc<Webauthn>,
    pub config: Arc<AppConfig>,
    pub keys: Arc<DataKeys>,
    pub blind: Arc<BlindIndexKey>,
    pub geocoder: Arc<Geocoder>,
    /// The Web Push channel; `None` when it is not configured.
    pub push: Option<Arc<PushService>>,
    /// Delivers notices: by Web Push when configured, by e-mail when the admin switched it on.
    pub sender: Sender<AppTransport>,
}

impl AppState {
    pub fn new(
        pool: PgPool,
        config: AppConfig,
        keys: DataKeys,
        blind: BlindIndexKey,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(&config.app_origin)?;
        let geocoder = Geocoder::new(config.geocoder_url.clone())?;
        let webauthn = WebauthnBuilder::new(&config.rp_id, &origin)?
            .rp_name(RP_NAME)
            .build()?;
        let keys = Arc::new(keys);
        let (push, sender) = PushService::from_config(&config, &pool, &keys)?;
        Ok(Self {
            pool,
            webauthn: Arc::new(webauthn),
            config: Arc::new(config),
            keys,
            blind: Arc::new(blind),
            geocoder: Arc::new(geocoder),
            push: push.map(Arc::new),
            sender,
        })
    }
}

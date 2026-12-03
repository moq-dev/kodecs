//! Manage the ALSA configuration cache.
use super::error::*;
pub fn update() -> Result<bool> {
	acheck!(snd_config_update()).map(|x| x != 0)
}

pub fn update_free_global() -> Result<()> {
	acheck!(snd_config_update_free_global()).map(|_| ())
}

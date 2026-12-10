//! Every `LimitId` has a finite calibrated default. The duplicate-entry check
//! (`DISCOVERY_LIMITS.len() == LimitId::COUNT`) lives in `host.rs` because the
//! table is crate-private.

use omni_plugin::LimitId;
use omni_plugin_host::discovery_host_config;
use strum::IntoEnumIterator;

#[test]
fn every_limit_id_has_a_finite_default() {
    let limits = discovery_host_config().limits;
    for id in LimitId::iter() {
        let value = limits
            .get(id)
            .unwrap_or_else(|| panic!("`{id}` has no default"));
        if id == LimitId::MaxRestartsPerCommand {
            assert_eq!(value, 0, "restarts stay off by default");
        } else {
            assert!(value > 0, "`{id}` must be positive");
        }
    }
}

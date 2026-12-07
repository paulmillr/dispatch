//! Explicit authorization for transport tests; consent behavior has its own tests.
pub fn grant() -> Option<messages::api::PermissionDecision> {
    Some(messages::api::PermissionDecision { capabilities: Some(messages::api::permission_capability_names::ALL.iter().map(|name| (*name).to_owned()).collect()) })
}

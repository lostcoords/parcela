/// Reserved for the managed Compose project.
pub const VARIABLES: [&str; 2] = ["COMPOSE_PROJECT_NAME", "COMPOSE_FILE"];

/// Compose's own rule for service names.
pub fn service_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name.as_bytes()[0].is_ascii_alphanumeric()
}

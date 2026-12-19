//! Ingress route kinds shared by scaffolding and route planning.

/// Who can reach a route, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Routed through the tunnel without an access group.
    Public,
    /// Routed through the tunnel behind the private access group.
    Private,
    /// Routed directly through Caddy.
    Direct,
}

impl Kind {
    /// The `holo.ingress` label value for this route kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Direct => "direct",
        }
    }
}

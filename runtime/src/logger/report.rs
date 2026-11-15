use serde::Serialize;

use super::{
    RuntimeActionKind, RuntimeLostLineage, RuntimeMetadata, RuntimeReason, RuntimeSite,
    RuntimeViolation, RuntimeViolationCause,
};

#[derive(Serialize)]
pub(super) struct Violation {
    tag: Tag,
    access: ActionKind,
    site: Site,
    /// The invalidating write: through `by_tag`, at `by_site`.
    #[serde(skip_serializing_if = "Option::is_none")]
    by_tag: Option<Tag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    by_site: Option<Site>,
    /// The tag the write invalidated, when `tag` only derives from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    hit_tag: Option<Tag>,
    /// Instead of a write: the access is outside the extent `tag` was
    /// borrowed for, set at this location (a field borrow).
    #[serde(skip_serializing_if = "Option::is_none")]
    outside: Option<Location>,
}

impl Violation {
    pub(super) fn from_violation(violation: &RuntimeViolation) -> Self {
        let mut report = Self {
            tag: Tag::from_metadata(&violation.tag),
            access: ActionKind::from(&violation.access),
            site: Site::from(&violation.site),
            by_tag: None,
            by_site: None,
            hit_tag: None,
            outside: None,
        };
        match &violation.cause {
            RuntimeViolationCause::Write { by_metadata, by_site, hit } => {
                report.by_tag = Some(Tag::from_metadata(by_metadata));
                report.by_site = Some(Site::from(by_site));
                report.hit_tag = hit.as_ref().map(Tag::from_metadata);
            }
            RuntimeViolationCause::OutOfExtent { extent_site } => {
                report.outside = Some(Location::from(*extent_site));
            }
        }
        report
    }
}

#[derive(Serialize)]
enum ActionKind {
    Read,
    Write,
}

impl From<&RuntimeActionKind> for ActionKind {
    fn from(access: &RuntimeActionKind) -> Self {
        match access {
            RuntimeActionKind::Read => Self::Read,
            RuntimeActionKind::Write => Self::Write,
        }
    }
}


#[derive(Serialize)]
struct Site {
    file: String,
    line: u32,
    column: u32,
    backtrace: String,
}

impl From<&RuntimeSite> for Site {
    fn from(site: &RuntimeSite) -> Self {
        Self {
            file: site.location.file().to_string(),
            line: site.location.line(),
            column: site.location.column(),
            // Empty for a site only located: only reported uses get a
            // backtrace, unless `AXM_FULL_BACKTRACES` is set.
            backtrace: site.bt.as_ref().map(|bt| bt.to_string()).unwrap_or_default(),
        }
    }
}

#[derive(Serialize)]
struct Metadata {
    name: String,
    /// The named pointer a temporary derives from; absent for a named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    site: Site,
}

impl From<&RuntimeMetadata> for Metadata {
    fn from(metadata: &RuntimeMetadata) -> Self {
        Self {
            name: metadata.name.to_string(),
            from: (metadata.from != metadata.name).then(|| metadata.from.to_string()),
            site: Site::from(&metadata.site),
        }
    }
}

#[derive(Serialize)]
struct Tag {
    metadata: Metadata,
}

impl Tag {
    fn from_metadata(metadata: &RuntimeMetadata) -> Self {
        Self {
            metadata: Metadata::from(metadata),
        }
    }
}

/// A pointer used with a fresh root because its value had no tag. `site` is
/// where the untracked value was produced; `first_use` is where the pointer
/// was first read, written or copied, with its backtrace.
#[derive(Serialize)]
pub(super) struct LostLineage {
    reason: Reason,
    name: String,
    site: Location,
    first_use: Site,
}

#[derive(Serialize)]
enum Reason {
    Load,
    StaleMemory,
    Assign,
    Integer,
    ForeignCall,
    UninstrumentedCall,
    IndirectCall,
    Param,
    Unknown,
}

#[derive(Serialize)]
struct Location {
    file: String,
    line: u32,
    column: u32,
}

impl From<&'static std::panic::Location<'static>> for Location {
    fn from(location: &'static std::panic::Location<'static>) -> Self {
        Self {
            file: location.file().to_string(),
            line: location.line(),
            column: location.column(),
        }
    }
}

impl LostLineage {
    pub(super) fn from_lost_lineage(lost: &RuntimeLostLineage) -> Self {
        let location = lost.origin.location;
        Self {
            reason: match lost.origin.reason {
                RuntimeReason::Load => Reason::Load,
                RuntimeReason::StaleMemory => Reason::StaleMemory,
                RuntimeReason::Assign => Reason::Assign,
                RuntimeReason::Integer => Reason::Integer,
                RuntimeReason::ForeignCall => Reason::ForeignCall,
                RuntimeReason::UninstrumentedCall => Reason::UninstrumentedCall,
                RuntimeReason::IndirectCall => Reason::IndirectCall,
                RuntimeReason::Param => Reason::Param,
                // Never reported by the engine.
                RuntimeReason::ExternParam | RuntimeReason::Unknown => Reason::Unknown,
            },
            name: lost.name.to_string(),
            site: Location::from(location),
            first_use: Site::from(&lost.first_use),
        }
    }
}

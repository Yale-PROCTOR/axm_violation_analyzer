use serde::Serialize;

use crate::runtime::engine::Engine;

use super::{RuntimeViolation, RuntimeSite, RuntimeTagId, RuntimeMetadata, RuntimeActionKind};

#[derive(Serialize)]
pub(super) struct Violation {
    tag: Tag,
    access: ActionKind,
    site: Site,
    by_tag: Tag,
    by_site: Site,
}

impl Violation {
    pub(super) fn from_violation(engine: &Engine, violation: &RuntimeViolation) -> Self {
        Self {
            tag: Tag::from_tag(engine, violation.tag_id),
            access: ActionKind::from(&violation.access),
            site: Site::from(&*violation.site),
            by_tag: Tag::from_tag(engine, violation.by_tag),
            by_site: Site::from(&*violation.by_site),
        }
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
            backtrace: format!("{}", &site.bt),
        }
    }
}

#[derive(Serialize)]
struct Metadata {
    name: String,
    site: Site,
}

impl From<&RuntimeMetadata> for Metadata {
    fn from(metadata: &RuntimeMetadata) -> Self {
        Self {
            name: metadata.name.to_string(),
            site: Site::from(&*metadata.site),
        }
    }
}

#[derive(Serialize)]
struct Tag {
    metadata: Metadata,
}

impl Tag {
    fn from_tag(engine: &Engine, tag: RuntimeTagId) -> Self {
        let target = engine.get_target(tag).unwrap();

        Self {
            metadata: Metadata::from(target.metadata.as_ref().unwrap()),
        }
    }
}

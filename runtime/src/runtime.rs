use std::fmt;
use std::collections::HashMap;


struct Tag {
    id: u32,
    target: String,
    parent: Option<u32>,
    valid: bool,
    created_at: String,
    invby: Option<(u32, String)>,
}

impl Default for Tag {
    fn default() -> Self {
        Self {
            id: 0,
            target: String::new(),
            parent: None,
            valid: true,
            created_at: String::new(),
            invby: None,
        }
    }
}


struct Violation {
    tag_id: u32,
    access: String,
    site: String,
    by_tag: u32,
    by_site: String,
}

impl Violation {
    fn new(tag_id: u32, access: String, site: String, by_tag: u32, by_site: String) -> Self {
        Self {
            tag_id, access, site, by_tag, by_site
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[AXM] {} at {} through tag#{} invalidated by write through tag#{} at {}",
            self.access, self.site, self.tag_id, self.by_tag, self.by_site
        )
    }
}

#[derive(Default)]
struct Engine {
    next_tag_id: u32,
    tags: HashMap<u32, Tag>,
    roots: HashMap<String, u32>,
    shadow: HashMap<String, u32>,
    violations: Vec<Violation>,
}

impl Engine {
    fn new() -> Self {
        Self::default()
    }

    fn register_tag(&mut self, mut tag: Tag) -> u32 {
        let tag_id = self.next_tag_id;
        self.next_tag_id += 1;

        tag.id = tag_id;
        self.tags.insert(tag_id, tag);
        tag_id
    }

    fn root(&mut self, loc: String) -> u32 {
        if let Some(&id) = self.roots.get(&loc) {
            return id;
        }
        let tag_id = self.register_tag(Tag {
            target: loc.clone(),
            created_at: "root".into(),
            ..Tag::default()
        });
        self.roots.insert(loc, tag_id);
        tag_id
    }

    fn derive(&mut self, src_id: u32, site: String) -> u32 {
        let src = &self.tags[&src_id];
        self.register_tag(Tag {
            target: src.target.clone(),
            parent: Some(src_id),
            valid: src.valid,
            created_at: site,
            invby: if !src.valid { src.invby.clone() } else { None },
            ..Tag::default()
        })
    }

    fn is_ancestor(&self, u: u32, t: u32) -> bool {
        let mut cur = Some(t);
        while let Some(cur_tag) = cur {
            if cur_tag == u {
                return true;
            }
            cur = self.tags[&cur_tag].parent;
        }
        false
    }

    fn _read(&mut self, tag_id: u32, site: String) {
        let t = &self.tags[&tag_id];
        if !t.valid {
            let (wt, ws) = t.invby.clone().unwrap();
            self.violations.push(Violation::new(tag_id, "read".into(), site, wt, ws));
        }
    }

    fn _write(&mut self, tag_id: u32, site: String) {
        let (is_valid, target, invby) = {
            let t = &self.tags[&tag_id];
            (t.valid, t.target.clone(), t.invby.clone())
        };

        if !is_valid {
            let (wt, ws) = invby.unwrap();
            self.violations.push(Violation::new(tag_id, "write".into(), site, wt, ws));
            return;
        }

        let invalid_tags: Vec<u32> = self.tags
            .values()
            .filter(|other| {
                other.id != tag_id
                    && other.valid
                    && other.target == target
                    && !self.is_ancestor(other.id, tag_id)
            })
            .map(|other| other.id)
            .collect();

        for id in invalid_tags {
            if let Some(other) = self.tags.get_mut(&id) {
                other.valid = false;
                other.invby = Some((tag_id, site.clone()));
            }
        }
    }


    pub fn addr_of(&mut self, dst: String, loc: String, site: String) {
        let root_id = self.root(loc);
        let derived_tag = self.derive(root_id, site);
        
        self.shadow.insert(dst, derived_tag);
    }

    pub fn ptr_copy(&mut self, dst: String, src: String, site: String) {
        let src_tag = self.shadow[&src];
        let derived_tag = self.derive(src_tag, site);

        self.shadow.insert(dst, derived_tag);
    }

    pub fn read(&mut self, var: String, site: String) {
        let tag_id = self.shadow[&var];
        self._read(tag_id, site);
    }

    pub fn write(&mut self, var: String, site: String) {
        let tag_id = self.shadow[&var];
        self._write(tag_id, site);
    }

    pub fn direct_write(&mut self, loc: String, site: String) {
        let root_id = self.root(loc);
        self._write(root_id, site);
    }

}

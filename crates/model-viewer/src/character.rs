use crate::{Game, Package, Vfs};

pub(crate) const BODY: &str = "Body";
const SLOTS: [&str; 5] = [BODY, "Face", "Hair", "Hat", "Fur"];
const ROLE_DIR: &str = "/Role/";
const MESH_DIRS: [&str; 2] = ["Meshes/Combat", "Meshes"];

#[derive(Debug, Clone)]
pub(crate) struct Character {
    slots: Vec<(&'static str, String)>,
}

impl Character {
    pub(crate) fn from_path(vfs: &Vfs, path: &str) -> Option<Self> {
        if vfs.game() != Game::SilverPalace {
            return None;
        }
        let (parent, _) = path.split_once(ROLE_DIR)?;
        let mut folders = parent.rsplit('/');
        let folder = folders.next()?;
        let names = [format!("{}{folder}", folders.next()?), folder.to_string()];
        let find = |slot: &str| {
            MESH_DIRS.iter().find_map(|dir| {
                names.iter().find_map(|name| {
                    ["_C_", "_"].iter().find_map(|infix| {
                        vfs.resolve_path(&format!(
                            "{parent}{ROLE_DIR}{dir}/SK_{name}{infix}{slot}01"
                        ))
                        .map(|e| e.path)
                    })
                })
            })
        };
        let slots: Vec<_> = SLOTS
            .iter()
            .filter_map(|slot| Some((*slot, find(slot)?)))
            .collect();
        slots
            .iter()
            .any(|(slot, _)| *slot == BODY)
            .then_some(Self { slots })
    }

    pub(crate) fn from_skeleton(vfs: &Vfs, mesh: &Package) -> Option<Self> {
        (1..=mesh.header.imports.len() as i32)
            .filter(|i| mesh.resolve(-i).is_some_and(|o| o.class == "Skeleton"))
            .find_map(|i| Self::from_path(vfs, &mesh.object_path(-i)?))
    }

    pub(crate) fn has_mesh(&self, path: &str) -> bool {
        self.slots.iter().any(|(_, p)| p.eq_ignore_ascii_case(path))
    }

    pub(crate) fn mesh(&self, slot: &str) -> Option<&str> {
        self.slots
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, path)| path.as_str())
    }

    pub(crate) fn meshes(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().map(|(_, path)| path.as_str())
    }

    pub(crate) fn remove(&mut self, slot: &str) {
        self.slots.retain(|(s, _)| *s != slot);
    }

    pub(crate) fn replace(&mut self, slot: &'static str, path: &str) {
        self.remove(slot);
        self.slots.push((slot, path.to_string()));
    }
}

pub(crate) fn slot_of(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next()?;
    SLOTS.into_iter().find(|slot| name.contains(slot))
}

pub(crate) fn is_body(path: &str) -> bool {
    matches!(slot_of(path), None | Some(BODY))
}

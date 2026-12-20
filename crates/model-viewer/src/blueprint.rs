// Bytecode layout ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/tree/master/CUE4Parse/UE4/Kismet

use std::collections::HashMap;

use anyhow::{Result, bail};

use crate::Package;
use crate::archive::Reader;
use crate::character::{self, is_body};
use crate::vfs::normalize_path;

const END_OF_SCRIPT: u8 = 0x53;
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Default)]
pub(crate) struct MaterialOverride {
    pub material: Option<String>,
    pub textures: HashMap<String, String>,
}

pub(crate) type SlotOverrides = HashMap<usize, MaterialOverride>;

#[derive(Debug, Clone, Default)]
pub(crate) struct ScriptedOutfit {
    pub body: String,
    pub components: HashMap<&'static str, String>,
    pub hidden: Vec<&'static str>,
    overrides: HashMap<String, SlotOverrides>,
}

impl ScriptedOutfit {
    pub(crate) fn overrides(&self, mesh: &str) -> Option<&SlotOverrides> {
        self.overrides.get(&mesh.to_ascii_lowercase())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Script {
    pub outfits: Vec<ScriptedOutfit>,
    pub always_hidden: Vec<&'static str>,
}

impl Script {
    pub(crate) fn read(pkg: &Package) -> Self {
        let mut script = Self::default();
        for i in 0..pkg.header.exports.len() {
            if pkg.export_class(i) == "Function"
                && let Ok(data) = pkg.export_data(i)
                && let Some(code) = find_bytecode(data)
            {
                script.run(statements(pkg, code));
            }
        }
        script
    }

    pub(crate) fn merge(&mut self, other: Self) {
        for outfit in other.outfits {
            self.keep(Some(outfit));
        }
        self.always_hidden.extend(other.always_hidden);
    }

    pub(crate) fn outfit(&self, body: &str) -> Option<&ScriptedOutfit> {
        self.outfits
            .iter()
            .find(|o| o.body.eq_ignore_ascii_case(body))
    }

    fn run(&mut self, statements: Vec<Expr>) {
        let mut paths: HashMap<String, String> = HashMap::new();
        let mut meshes: HashMap<String, String> = HashMap::new();
        let mut materials: HashMap<String, (String, usize)> = HashMap::new();
        let mut outfit: Option<ScriptedOutfit> = None;
        let mut condition: Option<&'static str> = None;

        for statement in statements {
            let matched_slot = condition.take();
            match statement {
                Expr::Branch(test) => condition = contains_slot(&test),
                Expr::Assign(target, value) => {
                    let Expr::Var(target) = *target else { continue };
                    materials.remove(&target);
                    if let Some((Expr::Var(component), name, args)) = value.method()
                        && name == "CreateDynamicMaterialInstance"
                        && let Some(Expr::Int(slot)) = args.first()
                    {
                        materials.insert(target.clone(), (component.clone(), *slot));
                    }
                    match value.path(&paths) {
                        Some(path) => paths.insert(target, path),
                        None => paths.remove(&target),
                    };
                }
                call => {
                    let Some((Expr::Var(target), name, args)) = call.method() else {
                        continue;
                    };
                    match name {
                        "SetSkinnedAssetAndUpdate" | "SetSkeletalMesh" | "SetSkeletalMeshAsset" => {
                            let Some(mesh) = args.first().and_then(|a| a.path(&paths)) else {
                                continue;
                            };
                            meshes.insert(target.clone(), mesh.to_ascii_lowercase());
                            if is_body(&mesh) {
                                self.keep(outfit.take());
                                outfit = Some(ScriptedOutfit {
                                    body: mesh,
                                    ..Default::default()
                                });
                            } else if let Some(outfit) = &mut outfit
                                && let Some(slot) = character::slot_of(&mesh)
                            {
                                outfit.components.insert(slot, mesh);
                            }
                        }
                        "SetMaterial" => {
                            if let Some(outfit) = &mut outfit
                                && let Some(mesh) = meshes.get(target)
                                && let Some(Expr::Int(slot)) = args.first()
                            {
                                let slots = outfit.overrides.entry(mesh.clone()).or_default();
                                let material = args.get(1).and_then(|a| a.path(&paths));
                                slots.insert(
                                    *slot,
                                    MaterialOverride {
                                        material,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                        "SetTextureParameterValue" => {
                            if let Some(outfit) = &mut outfit
                                && let Some((component, slot)) = materials.get(target)
                                && let Some(mesh) = meshes.get(component)
                                && let [Expr::Name(param), texture, ..] = args
                                && let Some(texture) = texture.path(&paths)
                            {
                                outfit
                                    .overrides
                                    .entry(mesh.clone())
                                    .or_default()
                                    .entry(*slot)
                                    .or_default()
                                    .textures
                                    .insert(param.to_ascii_lowercase(), texture);
                            }
                        }
                        "SetVisibility" => {
                            let Some(Expr::Bool(visible)) = args.first() else {
                                continue;
                            };
                            if let Some(slot) = matched_slot {
                                if !visible && !self.always_hidden.contains(&slot) {
                                    self.always_hidden.push(slot);
                                }
                            } else if let Some(outfit) = &mut outfit
                                && let Some(slot) = character::slot_of(target)
                            {
                                outfit.hidden.retain(|s| *s != slot);
                                if !visible {
                                    outfit.hidden.push(slot);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        self.keep(outfit);
    }

    fn keep(&mut self, outfit: Option<ScriptedOutfit>) {
        if let Some(outfit) = outfit
            && self.outfit(&outfit.body).is_none()
        {
            self.outfits.push(outfit);
        }
    }
}

fn contains_slot(test: &Expr) -> Option<&'static str> {
    let (name, args) = test.call()?;
    match args {
        [_, Expr::Text(text), ..] if name == "Contains" => {
            character::slot_of(text).filter(|s| *s != character::BODY)
        }
        _ => None,
    }
}

#[derive(Debug)]
enum Expr {
    Object(Option<String>),
    Text(String),
    Name(String),
    Int(usize),
    Bool(bool),
    Var(String),
    Call(String, Vec<Expr>),
    Member(Box<Expr>, Box<Expr>),
    Assign(Box<Expr>, Box<Expr>),
    Branch(Box<Expr>),
    Other,
}

impl Expr {
    fn call(&self) -> Option<(&str, &[Expr])> {
        match self {
            Expr::Call(name, args) => Some((name, args)),
            Expr::Member(_, member) => member.call(),
            _ => None,
        }
    }

    fn method(&self) -> Option<(&Expr, &str, &[Expr])> {
        let Expr::Member(object, member) = self else {
            return None;
        };
        let (name, args) = member.call()?;
        Some((object, name, args))
    }

    fn path(&self, variables: &HashMap<String, String>) -> Option<String> {
        match self {
            Expr::Object(path) => path.as_deref().map(normalize_path),
            Expr::Text(text) if text.starts_with('/') && !text.ends_with('/') => {
                Some(normalize_path(text))
            }
            Expr::Var(name) => variables.get(name).cloned(),
            _ => self.call()?.1.iter().find_map(|a| a.path(variables)),
        }
    }
}

fn find_bytecode(data: &[u8]) -> Option<&[u8]> {
    let size_at = |at: usize| -> Option<usize> {
        let bytes = data.get(at..at + 4)?.try_into().ok()?;
        usize::try_from(i32::from_le_bytes(bytes)).ok()
    };
    (0..data.len().saturating_sub(8))
        .filter_map(|at| {
            let (in_memory, stored) = (size_at(at)?, size_at(at + 4)?);
            let code = data.get(at + 8..(at + 8).checked_add(stored)?)?;
            (code.last() == Some(&END_OF_SCRIPT)
                && in_memory < stored.saturating_mul(6)
                && stored < in_memory.saturating_mul(3))
            .then_some(code)
        })
        .max_by_key(|code| code.len())
}

fn statements(pkg: &Package, code: &[u8]) -> Vec<Expr> {
    let mut decoder = Decoder {
        pkg,
        r: Reader::new(code),
        depth: 0,
    };
    let mut out = Vec::new();
    while decoder.r.remaining() > 0 {
        match decoder.expr() {
            Ok(e) => out.push(e),
            Err(e) => {
                log::debug!("{}: blueprint function cut short: {e:#}", pkg.path);
                break;
            }
        }
    }
    out
}

struct Decoder<'a> {
    pkg: &'a Package,
    r: Reader<'a>,
    depth: usize,
}

impl Decoder<'_> {
    fn name(&mut self) -> Result<String> {
        self.pkg.read_name(&mut self.r)
    }

    fn object(&mut self) -> Result<Option<String>> {
        let index = self.r.i32()?;
        Ok(self.pkg.object_path(index))
    }

    fn function(&mut self) -> Result<String> {
        let index = self.r.i32()?;
        Ok(self.pkg.resolve(index).map(|o| o.name).unwrap_or_default())
    }

    fn field(&mut self) -> Result<String> {
        let mut path = String::new();
        for _ in 0..self.r.count(8)? {
            path = self.pkg.read_name(&mut self.r)?;
        }
        self.r.skip(4)?;
        Ok(path)
    }

    fn until(&mut self, end: u8) -> Result<Vec<Expr>> {
        let mut out = Vec::new();
        loop {
            if self.r.clone().u8()? == end {
                self.r.skip(1)?;
                return Ok(out);
            }
            out.push(self.expr()?);
        }
    }

    fn skip_exprs(&mut self, count: usize) -> Result<Expr> {
        for _ in 0..count {
            self.expr()?;
        }
        Ok(Expr::Other)
    }

    fn boxed(&mut self) -> Result<Box<Expr>> {
        self.expr().map(Box::new)
    }

    fn expr(&mut self) -> Result<Expr> {
        if self.depth >= MAX_DEPTH {
            bail!("expression nested too deeply");
        }
        self.depth += 1;
        let expr = self.decode();
        self.depth -= 1;
        expr
    }

    fn decode(&mut self) -> Result<Expr> {
        let op = self.r.u8()?;
        Ok(match op {
            0x00 | 0x01 | 0x02 | 0x48 | 0x6c => Expr::Var(self.field()?),
            0x04 | 0x4e | 0x4f | 0x51 | 0x5d => self.skip_exprs(1)?,
            0x06 | 0x4c => {
                self.r.skip(4)?;
                Expr::Other
            }
            0x07 => {
                self.r.skip(4)?;
                Expr::Branch(self.boxed()?)
            }
            0x09 => {
                self.r.skip(3)?;
                self.skip_exprs(1)?
            }
            0x0f => {
                self.field()?;
                Expr::Assign(self.boxed()?, self.boxed()?)
            }
            0x14 | 0x43 | 0x44 | 0x5f | 0x60 => Expr::Assign(self.boxed()?, self.boxed()?),
            0x12 | 0x19 | 0x1a => {
                let object = self.boxed()?;
                self.r.skip(4)?;
                self.field()?;
                Expr::Member(object, self.boxed()?)
            }
            0x13 | 0x2e | 0x52 | 0x54 | 0x55 => {
                self.r.skip(4)?;
                self.expr()?
            }
            0x18 | 0x5b => {
                self.r.skip(4)?;
                self.expr()?
            }
            0x1b | 0x45 => {
                let name = self.name()?;
                Expr::Call(name, self.until(0x16)?)
            }
            0x1c | 0x46 | 0x68 => {
                let name = self.function()?;
                Expr::Call(name, self.until(0x16)?)
            }
            0x1d => usize::try_from(self.r.i32()?).map_or(Expr::Other, Expr::Int),
            0x24 | 0x2c => Expr::Int(self.r.u8()?.into()),
            0x25 => Expr::Int(0),
            0x26 => Expr::Int(1),
            0x27 => Expr::Bool(true),
            0x28 => Expr::Bool(false),
            0x1e => {
                self.r.skip(4)?;
                Expr::Other
            }
            0x35..=0x37 => {
                self.r.skip(8)?;
                Expr::Other
            }
            0x1f => {
                let mut text = Vec::new();
                loop {
                    match self.r.u8()? {
                        0 => break,
                        b => text.push(b),
                    }
                }
                Expr::Text(String::from_utf8_lossy(&text).into_owned())
            }
            0x34 => {
                let mut text = Vec::new();
                loop {
                    match self.r.u16()? {
                        0 => break,
                        c => text.push(c),
                    }
                }
                Expr::Text(String::from_utf16_lossy(&text))
            }
            0x20 => Expr::Object(self.object()?),
            0x21 => Expr::Name(self.name()?),
            0x22 | 0x23 => {
                self.r.skip(24)?;
                Expr::Other
            }
            0x29 => match self.r.u8()? {
                0 => Expr::Other,
                1 => self.skip_exprs(3)?,
                2 | 3 => self.skip_exprs(1)?,
                4 => {
                    self.r.skip(4)?;
                    self.skip_exprs(2)?
                }
                kind => bail!("unknown text literal {kind}"),
            },
            0x2a => Expr::Object(None),
            0x2f => {
                self.r.skip(8)?;
                self.until(0x30)?;
                Expr::Other
            }
            0x31 => {
                self.expr()?;
                self.until(0x32)?;
                Expr::Other
            }
            0x33 => {
                self.field()?;
                Expr::Other
            }
            0x38 => {
                self.r.skip(1)?;
                self.expr()?
            }
            0x42 => {
                self.field()?;
                self.skip_exprs(1)?
            }
            0x4b => {
                self.name()?;
                Expr::Other
            }
            0x61 => {
                self.name()?;
                self.skip_exprs(2)?
            }
            0x5c | 0x62 | 0x6b => self.skip_exprs(2)?,
            0x64 => {
                self.field()?;
                self.skip_exprs(1)?
            }
            0x65 => {
                self.field()?;
                self.r.skip(4)?;
                self.until(0x66)?;
                Expr::Other
            }
            0x67 => self.expr()?,
            0x69 => {
                let cases = self.r.u16()?;
                self.r.skip(4)?;
                self.expr()?;
                for _ in 0..cases {
                    self.expr()?;
                    self.r.skip(4)?;
                    self.expr()?;
                }
                self.skip_exprs(1)?
            }
            0x0b | 0x15 | 0x16 | 0x17 | 0x2d | 0x4d | 0x50 | 0x53 | 0x5a | 0x5e => Expr::Other,
            _ => bail!("unknown opcode {op:#x} at {}", self.r.pos()),
        })
    }
}

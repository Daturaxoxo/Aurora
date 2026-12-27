// From CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/tree/master/CUE4Parse/UE4/Versions

use std::collections::HashMap;

use anyhow::{Result, ensure};
use backend::retoc::EngineVersion;

use crate::Unsupported;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game {
    Nte,
    SilverPalace,
}

impl Game {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "nte" => Some(Game::Nte),
            "sp" => Some(Game::SilverPalace),
            _ => None,
        }
    }

    pub(crate) fn engine_version(self) -> EngineVersion {
        match self {
            Game::Nte => EngineVersion::UE5_6,
            Game::SilverPalace => EngineVersion::UE5_4,
        }
    }

    pub(crate) fn base_color_param(self) -> &'static str {
        match self {
            Game::Nte => "BaseColor",
            Game::SilverPalace => "BaseMap",
        }
    }

    fn ue5(self) -> i32 {
        match self {
            Game::Nte => ue5::UE5_6,
            Game::SilverPalace => ue5::UE5_4,
        }
    }
}

pub mod ue5 {
    pub const LARGE_WORLD_COORDINATES: i32 = 1004;
    pub const FSOFTOBJECTPATH_REMOVE_ASSET_PATH_FNAMES: i32 = 1007;
    pub const PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION: i32 = 1011;
    pub const PROPERTY_TAG_COMPLETE_TYPE_NAME: i32 = 1012;
    pub const UE5_4: i32 = 1012;
    pub const UE5_6: i32 = 1017;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Custom {
    Editor,
    Release,
    UE5Main,
    FortniteMain,
    Rendering,
    UE5ReleaseStream,
    UE5SpecialProject,
    AnimObject,
    Core,
    RecomputeTangent,
    SkeletalMesh,
}

impl Custom {
    const fn guid(self) -> [u32; 4] {
        match self {
            Custom::Editor => [0xE4B068ED, 0xF49442E9, 0xA231DA0B, 0x2E46BB41],
            Custom::Release => [0x9C54D522, 0xA8264FBE, 0x94210746, 0x61B482D0],
            Custom::UE5Main => [0x697DD581, 0xE64F41AB, 0xAA4A51EC, 0xBEB7B628],
            Custom::FortniteMain => [0x601D1886, 0xAC644F84, 0xAA16D3DE, 0x0DEAC7D6],
            Custom::Rendering => [0x12F88B9F, 0x88754AFC, 0xA67CD90C, 0x383ABD29],
            Custom::UE5ReleaseStream => [0xD89B5E42, 0x24BD4D46, 0x8412ACA8, 0xDF641779],
            Custom::UE5SpecialProject => [0x59DA5D52, 0x12324948, 0xB8785978, 0x70B8E98B],
            Custom::AnimObject => [0xAF43A65D, 0x7FD34947, 0x98733E8E, 0xD9C1BB05],
            Custom::Core => [0x375EC13C, 0x06E448FB, 0xB50084F0, 0x262A717E],
            Custom::RecomputeTangent => [0x5579F886, 0x933A4C1F, 0x83BA087B, 0x6361B92F],
            Custom::SkeletalMesh => [0xD78A4A00, 0xE8584697, 0xBAA819B5, 0x487D46B4],
        }
    }

    const fn ue5_6_default(self) -> i32 {
        match self {
            Custom::Editor => 40,
            Custom::Release => 44,
            Custom::UE5Main => 121,
            Custom::FortniteMain => 207,
            Custom::Rendering => 49,
            Custom::UE5ReleaseStream => 56,
            Custom::UE5SpecialProject => 9,
            Custom::AnimObject => 15,
            Custom::Core => 4,
            Custom::RecomputeTangent => 2,
            Custom::SkeletalMesh => 18,
        }
    }

    const fn ue5_4_default(self) -> i32 {
        match self {
            Custom::UE5Main => 119,
            Custom::FortniteMain => 134,
            Custom::Rendering => 48,
            Custom::UE5ReleaseStream => 51,
            Custom::UE5SpecialProject => 8,
            _ => self.ue5_6_default(),
        }
    }

    const fn default_for(self, game: Game) -> i32 {
        match game {
            Game::Nte => self.ue5_6_default(),
            Game::SilverPalace => self.ue5_4_default(),
        }
    }

    fn key(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        for (i, part) in self.guid().iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&part.to_le_bytes());
        }
        out
    }
}

pub mod pak {
    pub const MAGIC: u32 = 0x5A6F12E1;
    pub const UTF8_PAK_DIRECTORY: u32 = 12;
}

pub mod gates {
    pub const EDITOR_CULTURE_INVARIANT_TEXT_KEY_STABILITY: i32 = 32;
    pub const RELEASE_FFIELDPATH_OWNER_SERIALIZATION: i32 = 30;
    pub const FORTNITE_FFIELDPATH_OWNER_SERIALIZATION: i32 = 33;
    pub const FORTNITE_SOFTOBJECTPATH_UTF8_SUBPATHS: i32 = 192;
    pub const RENDERING_INCREASE_NORMAL_PRECISION: i32 = 26;
    pub const RENDERING_STATIC_MESH_SECTION_FORCE_OPAQUE: i32 = 37;
    pub const UE5_RELEASE_REMOVING_TESSELLATION: i32 = 3;
    pub const UE5_RELEASE_ADD_CLOTH_MAPPING_LOD_BIAS: i32 = 15;
    pub const RELEASE_ADD_SKELETAL_MESH_SECTION_DISABLE: i32 = 12;
    pub const RELEASE_WEIGHT_FMESH_TO_MESH_VERT_DATA: i32 = 33;
    pub const UE5_MAIN_SKEL_MESH_SECTION_VISIBLE_IN_RAY_TRACING: i32 = 54;
    pub const UE5_MAIN_INCREASED_SKIN_WEIGHT_PRECISION: i32 = 90;
    pub const UE5_MAIN_SKELETAL_VERTEX_ATTRIBUTES: i32 = 113;
    pub const UE5_MAIN_SKELETAL_MESH_UNIFIED_BONE_MAP: i32 = 123;
    pub const SPECIAL_PROJECT_SERIALIZE_SKELETAL_MESH_MORPH_TARGET_RENDER_DATA: i32 = 7;
    pub const FORTNITE_SKELETAL_HALF_EDGE_DATA: i32 = 134;
    pub const FORTNITE_MESH_MATERIAL_SLOT_OVERLAY_MATERIAL_ADDED: i32 = 196;
    pub const EDITOR_REFACTOR_MESH_EDITOR_MATERIALS: i32 = 8;
    pub const CORE_SKELETAL_MATERIAL_EDITOR_DATA_STRIPPING: i32 = 3;
    pub const RECOMPUTE_TANGENT_VERTEX_COLOR_MASK: i32 = 2;
    pub const RENDERING_TEXTURE_STREAMING_MESH_UV_CHANNEL_DATA: i32 = 10;
    pub const ANIM_INCREASE_BONE_INDEX_LIMIT_PER_CHUNK: i32 = 4;
    pub const ANIM_UNLIMITED_BONE_INFLUENCES: i32 = 5;
    pub const SKELETAL_MESH_COMPACT_CLOTH_VERTEX_BUFFER: i32 = 10;
    pub const SKELETAL_MESH_SPLIT_MODEL_AND_RENDER_DATA: i32 = 12;
}

#[derive(Debug, Clone)]
pub struct Versions {
    pub ue5: i32,
    game: Game,
    custom: HashMap<[u8; 16], i32>,
}

impl Versions {
    pub fn from_package(
        game: Game,
        file_version_ue5: i32,
        unversioned: bool,
        custom: &[([u8; 16], i32)],
    ) -> Self {
        let ue5 = if unversioned || file_version_ue5 == 0 {
            game.ue5()
        } else {
            file_version_ue5
        };
        Self {
            ue5,
            game,
            custom: custom.iter().copied().collect(),
        }
    }

    pub fn custom(&self, cv: Custom) -> i32 {
        self.custom
            .get(&cv.key())
            .copied()
            .unwrap_or(cv.default_for(self.game))
    }

    pub fn ensure_supported(&self, class: &str) -> Result<()> {
        ensure!(
            self.ue5 >= self.game.ue5(),
            Unsupported(format!(
                "{class} from UE5 file version {} (this game uses {})",
                self.ue5,
                self.game.ue5()
            ))
        );
        Ok(())
    }

    pub fn ue5_6(&self) -> bool {
        self.ue5 >= ue5::UE5_6
    }

    // Silver Palace backports this to its 5.4 engine:
    // https://github.com/FabianFG/CUE4Parse/commit/cdfa8a2d2cb351331b017f15e0deeca53dc6ea6f
    pub fn static_ray_tracing_header(&self) -> bool {
        self.ue5_6() || self.game == Game::SilverPalace
    }

    pub fn lwc(&self) -> bool {
        self.ue5 >= ue5::LARGE_WORLD_COORDINATES
    }
}

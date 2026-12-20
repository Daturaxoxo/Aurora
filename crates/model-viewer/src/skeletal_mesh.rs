// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/SkeletalMesh/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/Animation/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Readers/FBitArchive.cs

use anyhow::{Context, Result, bail, ensure};

use crate::archive::Reader;
use crate::mesh::{
    self, Aabb, Bone, LodData, MAX_INFLUENCES, MaterialSlot, MeshData, MeshDetail, Morph,
    MorphDelta, Section, Skeleton, SkinData, Transform,
};
use crate::package::Package;
use crate::properties::{self, Property};
use crate::render::{self, StripFlags};
use crate::static_mesh::{position_buffer, static_mesh_vertex_buffer};
use crate::version::{Custom, Versions, gates};
use crate::{Unsupported, bulk};

const CDSF_ADJACENCY_DATA: u8 = 1;
const CDSF_DUPLICATED_VERTICES: u8 = 1;
const MESH_DEFORMER_STRIP_FLAG: u8 = 1;
const MESH_TO_MESH_VERT_DATA_SIZE: usize = 64;
const CLOTH_SECTION_DATA_SIZE: usize = 20;
const MORPH_BATCH_HEADER_SIZE: usize = 40;

struct RawSection {
    material_index: i16,
    base_index: u32,
    num_triangles: u32,
    base_vertex: u32,
    num_vertices: u32,
    bone_map: Vec<u16>,
    has_cloth: bool,
    disabled: bool,
}

struct RawWeights {
    indices: Vec<Vec<u16>>,
    weights: Vec<Vec<f32>>,
}

struct MorphBuffers {
    batches: Vec<MorphBatch>,
    batch_start: Vec<u32>,
    batches_per_morph: Vec<u32>,
    position_precision: f32,
    tangent_precision: f32,
}

struct MorphBatch {
    deltas: Vec<(u32, [i64; 3], [i64; 3])>,
    position_min: [i32; 3],
    tangent_min: [i32; 3],
    tangents: bool,
}

pub fn read<'a>(
    pkg: &'a Package,
    export: usize,
    props: &[Property],
    r: &mut Reader<'a>,
    detail: MeshDetail,
) -> Result<MeshData> {
    let v = &pkg.versions;
    v.ensure_supported("SkeletalMesh")?;
    ensure!(
        v.custom(Custom::SkeletalMesh) >= gates::SKELETAL_MESH_SPLIT_MODEL_AND_RENDER_DATA,
        Unsupported("SkeletalMesh before the model/render data split".into())
    );
    let strip = StripFlags::read(r)?;
    ensure!(
        strip.editor_stripped() && pkg.filter_editor_only(),
        Unsupported("SkeletalMesh with editor data".into())
    );
    render::skip_box_sphere_bounds(r, v)?;
    let materials = r
        .vec(4, |r| skeletal_material(pkg, r, v))
        .context("skeletal materials")?;
    let skeleton = reference_skeleton(pkg, r, v).context("reference skeleton")?;
    let cooked = r.bool32()?;
    ensure!(
        cooked,
        Unsupported("SkeletalMesh without cooked render data".into())
    );

    let has_colors = properties::find(props, "bHasVertexColors")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let morph_names = morph_names(pkg, props);
    let material_maps = lod_material_maps(props);

    let lod_count = r.count(1)?;
    let mut lods = Vec::with_capacity(lod_count);
    for i in 0..lod_count {
        let lod = read_lod(pkg, r, v, has_colors, &morph_names, &skeleton, detail)
            .with_context(|| format!("LOD {i}"))?;
        if let Some(mut lod) = lod {
            if let Some(map) = material_maps.get(i) {
                for (s, &m) in lod.sections.iter_mut().zip(map) {
                    if m >= 0 && (m as usize) < materials.len() {
                        s.material_index = m as u32;
                    }
                }
            }
            lods.push(lod);
            if detail == MeshDetail::Preview {
                break;
            }
        }
    }
    let lod0 = lods
        .first()
        .filter(|l| !l.positions.is_empty())
        .context("SkeletalMesh has no LOD render data")?;
    let bounds = Aabb::from_points(&lod0.positions).context("LOD0 has no vertices")?;
    Ok(MeshData {
        name: pkg.header.exports[export].object_name.clone(),
        lods,
        materials,
        bounds,
        skeleton: Some(skeleton),
    })
}

fn skeletal_material(pkg: &Package, r: &mut Reader, v: &Versions) -> Result<MaterialSlot> {
    let interface = r.i32()?;
    ensure!(
        v.custom(Custom::Editor) >= gates::EDITOR_REFACTOR_MESH_EDITOR_MATERIALS,
        Unsupported("skeletal materials before RefactorMeshEditorMaterials".into())
    );
    let slot = pkg.read_name(r)?;
    let mut imported = None;
    let has_imported =
        if v.custom(Custom::Core) >= gates::CORE_SKELETAL_MATERIAL_EDITOR_DATA_STRIPPING {
            r.bool32()?
        } else {
            !pkg.filter_editor_only()
        };
    if has_imported {
        imported = Some(pkg.read_name(r)?);
    }
    if v.custom(Custom::Rendering) >= gates::RENDERING_TEXTURE_STREAMING_MESH_UV_CHANNEL_DATA {
        let _initialized = r.bool32()?;
        let _override_densities = r.bool32()?;
        r.skip(4 * 4)?;
    }
    if v.custom(Custom::FortniteMain) >= gates::FORTNITE_MESH_MATERIAL_SLOT_OVERLAY_MATERIAL_ADDED {
        let _overlay = r.i32()?;
    }
    let name = [Some(slot), imported]
        .into_iter()
        .flatten()
        .find(|n| !n.is_empty() && n != "None")
        .unwrap_or_default();
    Ok(MaterialSlot {
        name,
        material_path: pkg.object_path(interface),
    })
}

fn reference_skeleton(pkg: &Package, r: &mut Reader, v: &Versions) -> Result<Skeleton> {
    let infos = r.vec(12, |r| Ok((pkg.read_name(r)?, r.i32()?)))?;
    let poses = r.vec(if v.lwc() { 80 } else { 40 }, |r| {
        let mut f = || -> Result<f64> {
            Ok(if v.lwc() {
                r.f64()?
            } else {
                f64::from(r.f32()?)
            })
        };
        let q = [f()?, f()?, f()?, f()?];
        let t = [f()?, f()?, f()?];
        let s = [f()?, f()?, f()?];
        Ok(Transform {
            rotation: mesh::rotation(q),
            translation: mesh::position([t[0] as f32, t[1] as f32, t[2] as f32]),
            scale: mesh::scale(s),
        })
    })?;
    ensure!(
        infos.len() == poses.len(),
        "{} bone infos but {} bone poses",
        infos.len(),
        poses.len()
    );
    let _name_to_index = r.vec(12, |r| Ok((pkg.read_name(r)?, r.i32()?)))?;

    let mut bones: Vec<Bone> = Vec::with_capacity(infos.len());
    let mut globals = Vec::with_capacity(infos.len());
    let mut rigids = Vec::with_capacity(infos.len());
    for (i, ((name, parent), local)) in infos.into_iter().zip(poses).enumerate() {
        let parent = if parent < 0 {
            None
        } else {
            let p = parent as usize;
            ensure!(
                p < i,
                "bone {i} ({name}) has parent {p} that is not before it"
            );
            Some(p)
        };
        let m = local.matrix();
        let rigid_local = Transform {
            scale: [1.0; 3],
            ..local
        }
        .matrix();
        let (global, rigid) = match parent {
            Some(p) => (
                mesh::mat_mul(&globals[p], &m),
                mesh::mat_mul(&rigids[p], &rigid_local),
            ),
            None => (m, rigid_local),
        };
        let inverse_bind = match mesh::affine_inverse(&global) {
            Some(inv) => inv,
            None => {
                log::warn!("bone {i} ({name}) has a singular bind pose; inverting without scale");
                mesh::affine_inverse(&rigid)
                    .with_context(|| format!("bone {i} ({name}) has a singular rigid bind pose"))?
            }
        };
        globals.push(global);
        rigids.push(rigid);
        bones.push(Bone {
            name,
            parent,
            local,
            inverse_bind,
        });
    }
    Ok(Skeleton { bones })
}

fn morph_names(pkg: &Package, props: &[Property]) -> Vec<String> {
    properties::find(props, "MorphTargets")
        .and_then(|v| v.as_array())
        .unwrap_or_default()
        .iter()
        .map(|m| {
            m.as_object()
                .and_then(|i| pkg.resolve(i))
                .map(|o| o.name)
                .unwrap_or_default()
        })
        .collect()
}

fn lod_material_maps(props: &[Property]) -> Vec<Vec<i64>> {
    properties::find(props, "LODInfo")
        .and_then(|v| v.as_array())
        .unwrap_or_default()
        .iter()
        .map(|info| {
            info.as_struct()
                .and_then(|f| properties::find(f, "LODMaterialMap"))
                .and_then(|m| m.as_array())
                .unwrap_or_default()
                .iter()
                .map(|x| x.as_i64().unwrap_or(-1))
                .collect()
        })
        .collect()
}

fn read_section(r: &mut Reader, v: &Versions) -> Result<RawSection> {
    let strip = StripFlags::read(r)?;
    let material_index = r.i16()?;
    let base_index = r.u32()?;
    let num_triangles = r.u32()?;
    let _recompute_tangent = r.bool32()?;
    if v.custom(Custom::RecomputeTangent) >= gates::RECOMPUTE_TANGENT_VERTEX_COLOR_MASK {
        let _mask_channel = r.u8()?;
    }
    if v.custom(Custom::Editor) >= gates::EDITOR_REFACTOR_MESH_EDITOR_MATERIALS {
        let _cast_shadow = r.bool32()?;
    }
    if v.custom(Custom::UE5Main) >= gates::UE5_MAIN_SKEL_MESH_SECTION_VISIBLE_IN_RAY_TRACING {
        let _visible_in_ray_tracing = r.bool32()?;
    }
    let base_vertex = r.u32()?;
    ensure!(
        v.custom(Custom::Release) >= gates::RELEASE_WEIGHT_FMESH_TO_MESH_VERT_DATA,
        Unsupported("cloth mapping data before WeightFMeshToMeshVertData".into())
    );
    let mut has_cloth = false;
    let mut skip_cloth_mapping = |r: &mut Reader| -> Result<()> {
        let n = r.count(MESH_TO_MESH_VERT_DATA_SIZE)?;
        has_cloth |= n > 0;
        r.skip(n * MESH_TO_MESH_VERT_DATA_SIZE)
    };
    if v.custom(Custom::UE5ReleaseStream) >= gates::UE5_RELEASE_ADD_CLOTH_MAPPING_LOD_BIAS {
        let lods = r.count(4)?;
        for _ in 0..lods {
            skip_cloth_mapping(r)?;
        }
    } else {
        skip_cloth_mapping(r)?;
    }
    let bone_map = r.vec(2, |r| r.u16())?;
    let num_vertices = r.i32()?;
    ensure!(num_vertices >= 0, "negative section vertex count");
    let packed = r.i32()?;
    let _max_influences =
        if v.custom(Custom::UE5Main) >= gates::UE5_MAIN_SKELETAL_MESH_UNIFIED_BONE_MAP {
            packed & !(1 << 31)
        } else {
            packed
        };
    let _cloth_asset_index = r.i16()?;
    r.skip(CLOTH_SECTION_DATA_SIZE)?;
    if !strip.class_stripped(CDSF_DUPLICATED_VERTICES) {
        let n = r.count(4)?;
        r.skip(n * 4)?;
        let n = r.count(8)?;
        r.skip(n * 8)?;
    }
    let disabled = if v.custom(Custom::Release) >= gates::RELEASE_ADD_SKELETAL_MESH_SECTION_DISABLE
    {
        r.bool32()?
    } else {
        false
    };
    Ok(RawSection {
        material_index,
        base_index,
        num_triangles,
        base_vertex,
        num_vertices: num_vertices as u32,
        bone_map,
        has_cloth,
        disabled,
    })
}

fn read_lod<'a>(
    pkg: &'a Package,
    r: &mut Reader<'a>,
    v: &Versions,
    has_colors: bool,
    morph_names: &[String],
    skeleton: &Skeleton,
    detail: MeshDetail,
) -> Result<Option<LodData>> {
    let strip = StripFlags::read(r)?;
    let cooked_out = r.bool32()?;
    let inlined = r.bool32()?;
    let _required_bones = r.vec(2, |r| r.i16())?;
    if strip.av_stripped() || cooked_out {
        return Ok(None);
    }
    let sections = r.vec(32, |r| read_section(r, v))?;
    let _active_bones = r.vec(2, |r| r.i16())?;
    let _buffers_size = r.u32()?;
    let has_cloth = sections.iter().any(|s| s.has_cloth);

    let streamed = if inlined {
        Some(read_streamed(r, v, has_colors, has_cloth, detail).context("inlined LOD buffers")?)
    } else {
        let payload = bulk::read(pkg, r).context("LOD bulk data")?;
        if payload.is_empty() {
            None
        } else {
            let mut pr = Reader::new(payload);
            let s = read_streamed(&mut pr, v, has_colors, has_cloth, detail)
                .context("streamed LOD buffers")?;
            ensure!(
                pr.remaining() == 0,
                "{} unread bytes after streamed LOD buffers",
                pr.remaining()
            );
            skip_availability_info(r, v, has_cloth)?;
            Some(s)
        }
    };
    let Some(s) = streamed else {
        return Ok(None);
    };
    build_lod(s, &sections, morph_names, skeleton).map(Some)
}

struct Streamed {
    buffers: crate::static_mesh::Buffers,
    weights: RawWeights,
    morphs: Option<MorphBuffers>,
}

fn read_streamed(
    r: &mut Reader,
    v: &Versions,
    has_colors: bool,
    has_cloth: bool,
    detail: MeshDetail,
) -> Result<Streamed> {
    let strip = StripFlags::read(r)?;
    let indices = multisize_index_container(r).context("index buffer")?;
    let positions = position_buffer(r).context("position buffer")?;
    let mut buffers = static_mesh_vertex_buffer(r, v).context("static mesh vertex buffer")?;
    ensure!(
        buffers.normals.len() == positions.len(),
        "vertex buffer has {} vertices, position buffer {}",
        buffers.normals.len(),
        positions.len()
    );
    buffers.positions = positions;
    buffers.indices = indices;
    let weights = skin_weight_buffer(r, v, detail).context("skin weight buffer")?;
    if has_colors {
        buffers.colors = render::color_vertex_buffer(r).context("color vertex buffer")?;
    }
    if v.custom(Custom::UE5ReleaseStream) < gates::UE5_RELEASE_REMOVING_TESSELLATION
        && !strip.class_stripped(CDSF_ADJACENCY_DATA)
    {
        multisize_index_container(r).context("adjacency index buffer")?;
    }
    if has_cloth {
        skip_cloth_vertex_buffer(r, v).context("cloth vertex buffer")?;
    }
    skip_skin_weight_profiles(r).context("skin weight profiles")?;
    if v.ue5_6() {
        r.skip(6 * 4)?;
        render::skip_bulk_array(r).context("ray tracing geometry")?;
    } else {
        let n = r.count(1)?;
        r.skip(n)?;
    }
    let mut morphs = None;
    if v.custom(Custom::UE5SpecialProject)
        >= gates::SPECIAL_PROJECT_SERIALIZE_SKELETAL_MESH_MORPH_TARGET_RENDER_DATA
        && r.bool32()?
    {
        morphs = morph_buffers(r, detail).context("morph target buffers")?;
    }
    if v.custom(Custom::UE5Main) >= gates::UE5_MAIN_SKELETAL_VERTEX_ATTRIBUTES {
        let n = r.count(8)?;
        ensure!(
            n == 0,
            Unsupported(format!("{n} skeletal vertex attribute buffers"))
        );
    }
    if v.custom(Custom::FortniteMain) >= gates::FORTNITE_SKELETAL_HALF_EDGE_DATA {
        let deformer = StripFlags::read(r)?;
        if !deformer.class_stripped(MESH_DEFORMER_STRIP_FLAG) {
            let n = r.count(4)?;
            r.skip(n * 4)?;
            let n = r.count(4)?;
            r.skip(n * 4)?;
        }
    }
    Ok(Streamed {
        buffers,
        weights,
        morphs,
    })
}

fn multisize_index_container(r: &mut Reader) -> Result<Vec<u32>> {
    let size = r.u8()?;
    match size {
        2 => {
            let (_, n) = render::bulk_array_header(r, Some(2))?;
            let raw = r.bytes(n * 2)?.as_chunks::<2>().0;
            Ok(raw
                .iter()
                .map(|c| u32::from(u16::from_le_bytes(*c)))
                .collect())
        }
        4 => {
            let (_, n) = render::bulk_array_header(r, Some(4))?;
            let raw = r.bytes(n * 4)?.as_chunks::<4>().0;
            Ok(raw.iter().map(|c| u32::from_le_bytes(*c)).collect())
        }
        _ => bail!("invalid index size {size}"),
    }
}

fn skin_weight_buffer(r: &mut Reader, v: &Versions, detail: MeshDetail) -> Result<RawWeights> {
    ensure!(
        v.custom(Custom::AnimObject) >= gates::ANIM_UNLIMITED_BONE_INFLUENCES,
        Unsupported("skin weights before UnlimitedBoneInfluences".into())
    );
    let strip = StripFlags::read(r)?;
    let variable = r.bool32()?;
    let max_influences = r.u32()? as usize;
    let _num_bones = r.u32()?;
    let num_vertices = r.u32()? as usize;
    let index_16 = v.custom(Custom::AnimObject) >= gates::ANIM_INCREASE_BONE_INDEX_LIMIT_PER_CHUNK
        && r.bool32()?;
    let weight_16 = v.custom(Custom::UE5Main) >= gates::UE5_MAIN_INCREASED_SKIN_WEIGHT_PRECISION
        && r.bool32()?;
    ensure!(
        (1..=32).contains(&max_influences),
        "invalid max bone influences {max_influences}"
    );
    let data = if strip.av_stripped() {
        &[][..]
    } else {
        let (_, n) = render::bulk_array_header(r, Some(1))?;
        r.bytes(n)?
    };
    let lookup_strip = StripFlags::read(r)?;
    let _num_lookup_vertices = r.i32()?;
    let lookup = if lookup_strip.av_stripped() {
        Vec::new()
    } else {
        let (_, n) = render::bulk_array_header(r, Some(4))?;
        r.vec_n(n, |r| r.u32())?
    };

    if detail == MeshDetail::Preview {
        return Ok(RawWeights {
            indices: Vec::new(),
            weights: Vec::new(),
        });
    }

    let index_size = if index_16 { 2 } else { 1 };
    let weight_size = if weight_16 { 2 } else { 1 };
    let weight_scale = if weight_16 { 65535.0 } else { 255.0 };
    let mut out = RawWeights {
        indices: Vec::with_capacity(num_vertices),
        weights: Vec::with_capacity(num_vertices),
    };
    if data.is_empty() {
        return Ok(out);
    }
    let mut read_vertex = |d: &mut Reader, count: usize| -> Result<()> {
        let idx = d.vec_n(count, |d| {
            Ok(if index_16 {
                d.u16()?
            } else {
                u16::from(d.u8()?)
            })
        })?;
        let w = d.vec_n(count, |d| {
            Ok(if weight_16 {
                f32::from(d.u16()?)
            } else {
                f32::from(d.u8()?)
            } / weight_scale)
        })?;
        out.indices.push(idx);
        out.weights.push(w);
        Ok(())
    };
    if variable {
        ensure!(
            lookup.len() == num_vertices,
            "skin weight lookup has {} entries for {num_vertices} vertices",
            lookup.len()
        );
        for &l in &lookup {
            let mut d = Reader::at(data, (l >> 8) as usize)?;
            read_vertex(&mut d, (l & 0xff) as usize)?;
        }
    } else {
        let stride = max_influences * (index_size + weight_size);
        ensure!(
            data.len() == num_vertices * stride,
            "skin weight data has {} bytes, expected {num_vertices} x {max_influences} influences x {} bytes",
            data.len(),
            index_size + weight_size
        );
        let mut d = Reader::new(data);
        for _ in 0..num_vertices {
            read_vertex(&mut d, max_influences)?;
        }
    }
    Ok(out)
}

fn skip_cloth_vertex_buffer(r: &mut Reader, v: &Versions) -> Result<()> {
    let strip = StripFlags::read(r)?;
    if strip.av_stripped() {
        return Ok(());
    }
    render::skip_bulk_array(r)?;
    if v.custom(Custom::SkeletalMesh) >= gates::SKELETAL_MESH_COMPACT_CLOTH_VERTEX_BUFFER {
        let size = if v.custom(Custom::UE5ReleaseStream)
            >= gates::UE5_RELEASE_ADD_CLOTH_MAPPING_LOD_BIAS
        {
            12
        } else {
            8
        };
        let n = r.count(size)?;
        r.skip(n * size)?;
    }
    Ok(())
}

fn skip_skin_weight_profiles(r: &mut Reader) -> Result<()> {
    let n = r.count(8)?;
    for _ in 0..n {
        r.skip(8)?;
        let ids = r.count(1)?;
        r.skip(ids)?;
        let weights = r.count(1)?;
        r.skip(weights)?;
        let _per_vertex = r.u8()?;
        let m = r.count(8)?;
        r.skip(m * 8)?;
    }
    Ok(())
}

fn skip_availability_info(r: &mut Reader, v: &Versions, has_cloth: bool) -> Result<()> {
    let mut skip = 1 + 4;
    if v.custom(Custom::UE5ReleaseStream) < gates::UE5_RELEASE_REMOVING_TESSELLATION {
        skip += 1 + 4;
    }
    skip += 4 * 4 + 4 * 2 + 4 * 2;
    skip += 4 * 4;
    if v.custom(Custom::AnimObject) >= gates::ANIM_INCREASE_BONE_INDEX_LIMIT_PER_CHUNK {
        skip += 4;
    }
    if v.custom(Custom::UE5Main) >= gates::UE5_MAIN_INCREASED_SKIN_WEIGHT_PRECISION {
        skip += 4;
    }
    skip += 4;
    r.skip(skip)?;
    if has_cloth {
        let n = r.count(8)?;
        r.skip(n * 8 + 2 * 4)?;
        if v.custom(Custom::UE5ReleaseStream) >= gates::UE5_RELEASE_ADD_CLOTH_MAPPING_LOD_BIAS {
            r.skip(4 * n)?;
        }
    }
    let n = r.count(8)?;
    r.skip(n * 8)?;
    if v.ue5_6() {
        r.skip(6 * 4)?;
    }
    Ok(())
}

fn morph_buffers(r: &mut Reader, detail: MeshDetail) -> Result<Option<MorphBuffers>> {
    let words = r.count(4)?;
    let packed = r.bytes(words * 4)?;
    let n = r.count(16)?;
    r.skip(n * 16)?;
    let n = r.count(16)?;
    r.skip(n * 16)?;
    let batch_start = r.vec(4, |r| r.u32())?;
    let batches_per_morph = r.vec(4, |r| r.u32())?;
    let total = r.i32()?;
    let position_precision = r.f32()?;
    let tangent_precision = r.f32()?;
    if detail == MeshDetail::Preview {
        return Ok(None);
    }
    ensure!(
        total >= 0 && (total as usize).saturating_mul(MORPH_BATCH_HEADER_SIZE) <= packed.len(),
        "invalid morph batch count {total} for {} packed bytes",
        packed.len()
    );
    ensure!(
        batch_start.len() == batches_per_morph.len(),
        "morph batch tables differ in length"
    );
    let mut hr = Reader::new(packed);
    let batches = hr.vec_n(total as usize, |hr| morph_batch(hr, packed))?;
    Ok(Some(MorphBuffers {
        batches,
        batch_start,
        batches_per_morph,
        position_precision,
        tangent_precision,
    }))
}

fn morph_batch(r: &mut Reader, packed: &[u8]) -> Result<MorphBatch> {
    let data_offset = r.u32()? as usize;
    let bits = r.u32()?;
    let index_bits = bits & 0x1f;
    let position_bits = [(bits >> 5) & 0x1f, (bits >> 10) & 0x1f, (bits >> 15) & 0x1f];
    let tangents = (bits >> 20) & 1 == 1;
    let count = (bits >> 21) as usize;
    let index_min = r.u32()?;
    let position_min = [r.i32()?, r.i32()?, r.i32()?];
    let bits = r.u32()?;
    let tangent_bits = [bits & 0x1f, (bits >> 5) & 0x1f, (bits >> 10) & 0x1f];
    let tangent_min = [r.i32()?, r.i32()?, r.i32()?];

    let stride = u64::from(index_bits)
        + position_bits.iter().map(|&b| u64::from(b)).sum::<u64>()
        + if tangents {
            tangent_bits.iter().map(|&b| u64::from(b)).sum::<u64>()
        } else {
            0
        };
    let bytes = (stride * count as u64).div_ceil(8) as usize;
    let data = data_offset
        .checked_add(bytes)
        .and_then(|end| packed.get(data_offset..end))
        .with_context(|| {
            format!(
                "morph batch data {data_offset}+{bytes} exceeds {} packed bytes",
                packed.len()
            )
        })?;
    let mut br = BitReader { data, bit: 0 };
    let mut deltas = Vec::with_capacity(count);
    for i in 0..count {
        let vertex = u64::from(index_min) + i as u64 + br.read(index_bits)?;
        let vertex = u32::try_from(vertex).context("morph vertex index overflow")?;
        let p = [
            br.read(position_bits[0])? as i64,
            br.read(position_bits[1])? as i64,
            br.read(position_bits[2])? as i64,
        ];
        let t = if tangents {
            [
                br.read(tangent_bits[0])? as i64,
                br.read(tangent_bits[1])? as i64,
                br.read(tangent_bits[2])? as i64,
            ]
        } else {
            [0; 3]
        };
        deltas.push((vertex, p, t));
    }
    Ok(MorphBatch {
        deltas,
        position_min,
        tangent_min,
        tangents,
    })
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: u64,
}

impl BitReader<'_> {
    fn read(&mut self, bits: u32) -> Result<u64> {
        if bits == 0 {
            return Ok(0);
        }
        let end = self.bit + u64::from(bits);
        ensure!(
            end <= self.data.len() as u64 * 8,
            "bit read past end of morph data"
        );
        let mut value = 0u64;
        for i in 0..u64::from(bits) {
            let b = self.bit + i;
            let byte = self.data[(b >> 3) as usize];
            value |= u64::from((byte >> (b & 7)) & 1) << i;
        }
        self.bit = end;
        Ok(value)
    }
}

fn build_lod(
    s: Streamed,
    raw_sections: &[RawSection],
    morph_names: &[String],
    skeleton: &Skeleton,
) -> Result<LodData> {
    let b = s.buffers;
    let n = b.positions.len();
    if let Some(&bad) = b.indices.iter().find(|&&i| i as usize >= n) {
        bail!("index {bad} out of range for {n} vertices");
    }
    if let Some(c) = &b.colors {
        ensure!(
            c.len() == n,
            "color buffer has {} entries for {n} vertices",
            c.len()
        );
    }
    let mut sections = Vec::with_capacity(raw_sections.len());
    for (i, rs) in raw_sections.iter().enumerate() {
        let index_count = rs
            .num_triangles
            .checked_mul(3)
            .context("section triangle count overflow")?;
        let end = rs
            .base_index
            .checked_add(index_count)
            .context("section range overflow")?;
        ensure!(
            end as usize <= b.indices.len(),
            "section {i} indices {}..{end} exceed index buffer of {}",
            rs.base_index,
            b.indices.len()
        );
        ensure!(
            rs.material_index >= 0,
            "section {i} has negative material index"
        );
        if rs.disabled {
            continue;
        }
        sections.push(Section {
            material_index: rs.material_index as u32,
            first_index: rs.base_index,
            index_count,
        });
    }
    let skin = skin_data(&s.weights, raw_sections, n, skeleton.bones.len())?;
    let morphs = match &s.morphs {
        Some(m) => decode_morphs(m, morph_names, n)?,
        None => Vec::new(),
    };
    Ok(LodData {
        positions: b.positions,
        normals: b.normals,
        tangents: b.tangents,
        uvs: b.uvs,
        colors: b.colors,
        indices: b.indices,
        sections,
        skin,
        morphs,
    })
}

fn skin_data(
    w: &RawWeights,
    sections: &[RawSection],
    vertex_count: usize,
    bone_count: usize,
) -> Result<Option<SkinData>> {
    if w.indices.is_empty() {
        return Ok(None);
    }
    ensure!(
        w.indices.len() == vertex_count,
        "skin weights cover {} vertices, mesh has {vertex_count}",
        w.indices.len()
    );
    let mut owner = vec![None; vertex_count];
    for (si, s) in sections.iter().enumerate() {
        let start = s.base_vertex as usize;
        let end = start
            .checked_add(s.num_vertices as usize)
            .filter(|&e| e <= vertex_count)
            .with_context(|| {
                format!(
                    "section {si} vertices {start}+{} exceed {vertex_count}",
                    s.num_vertices
                )
            })?;
        for o in &mut owner[start..end] {
            *o = Some(si);
        }
    }
    let mut out = SkinData {
        joints: Vec::with_capacity(vertex_count),
        weights: Vec::with_capacity(vertex_count),
    };
    for (vi, (idx, wt)) in w.indices.iter().zip(&w.weights).enumerate() {
        let si = owner[vi].with_context(|| format!("vertex {vi} belongs to no section"))?;
        let bone_map = &sections[si].bone_map;
        let mut infl: Vec<(u16, f32)> = Vec::with_capacity(idx.len());
        for (&i, &wv) in idx.iter().zip(wt) {
            if wv <= 0.0 {
                continue;
            }
            let bone = *bone_map.get(i as usize).with_context(|| {
                format!(
                    "vertex {vi} uses bone map slot {i}, section {si} has {}",
                    bone_map.len()
                )
            })?;
            ensure!(
                (bone as usize) < bone_count,
                "vertex {vi} references bone {bone}, skeleton has {bone_count}"
            );
            infl.push((bone, wv));
        }
        infl.sort_by(|a, b| b.1.total_cmp(&a.1));
        infl.truncate(MAX_INFLUENCES);
        let total: f32 = infl.iter().map(|x| x.1).sum();
        let mut joints = [0u16; MAX_INFLUENCES];
        let mut weights = [0f32; MAX_INFLUENCES];
        for (k, (j, wv)) in infl.into_iter().enumerate() {
            joints[k] = j;
            weights[k] = if total > 0.0 { wv / total } else { 0.0 };
        }
        out.joints.push(joints);
        out.weights.push(weights);
    }
    Ok(Some(out))
}

fn decode_morphs(m: &MorphBuffers, names: &[String], vertex_count: usize) -> Result<Vec<Morph>> {
    let mut out = Vec::with_capacity(m.batch_start.len());
    for (mi, (&start, &count)) in m.batch_start.iter().zip(&m.batches_per_morph).enumerate() {
        let mut deltas = Vec::new();
        let mut dropped = 0usize;
        for bi in 0..count {
            let idx = start as usize + bi as usize;
            let batch = m.batches.get(idx).with_context(|| {
                format!("morph {mi} batch {idx} out of range ({})", m.batches.len())
            })?;
            for &(vertex, p, t) in &batch.deltas {
                if vertex as usize >= vertex_count {
                    dropped += 1;
                    continue;
                }
                let pos = |k: usize| {
                    (i64::from(batch.position_min[k]) + p[k]) as f32 * m.position_precision
                };
                let tan = |k: usize| {
                    if batch.tangents {
                        (i64::from(batch.tangent_min[k]) + t[k]) as f32 * m.tangent_precision
                    } else {
                        0.0
                    }
                };
                deltas.push(MorphDelta {
                    vertex,
                    position: mesh::position([pos(0), pos(1), pos(2)]),
                    normal: mesh::direction([tan(0), tan(1), tan(2)]),
                });
            }
        }
        let name = names.get(mi).cloned().unwrap_or_default();
        if dropped > 0 {
            log::warn!(
                "morph {mi} ({name}): dropped {dropped} deltas past the LOD's {vertex_count} vertices"
            );
        }
        out.push(Morph { name, deltas });
    }
    Ok(out)
}

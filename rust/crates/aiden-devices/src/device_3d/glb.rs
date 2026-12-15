//! A small, real binary glTF 2.0 (GLB) loader for the bundled device models and minimal rigs.
//! Reads nodes, transforms, meshes, accessors (including interleaved buffer views), indices,
//! normals, UVs and materials; textures are left for the renderer.

use serde_json::Value;

use super::geometry::Geometry;
use super::math::{Matrix4, Quaternion, Vec3};
use super::scene::{Material, MaterialRef, NodeExt, NodeRef, create_group, create_mesh, material_ref};

const GLB_MAGIC: u32 = 0x4654_6c67;
const CHUNK_JSON: u32 = 0x4e4f_534a;
const CHUNK_BIN: u32 = 0x004e_4942;

struct Gltf {
    json: Value,
    bin: Vec<u8>,
    materials: Vec<MaterialRef>,
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn buffer_view(gltf: &Gltf, index: usize) -> Result<&Value, String> {
    gltf.json.get("bufferViews").and_then(|views| views.get(index)).ok_or_else(|| format!("Missing bufferView {index}"))
}

fn accessor(gltf: &Gltf, index: usize) -> Result<&Value, String> {
    gltf.json
        .get("accessors")
        .and_then(|accessors| accessors.get(index))
        .ok_or_else(|| format!("Missing accessor {index}"))
}

fn component_size(component_type: u64) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

fn read_float_accessor(gltf: &Gltf, index: usize, components: usize) -> Result<Vec<Vec<f64>>, String> {
    let acc = accessor(gltf, index)?;
    let count = acc.get("count").and_then(Value::as_u64).ok_or("accessor count")? as usize;
    let component_type = acc.get("componentType").and_then(Value::as_u64).unwrap_or(5126);
    if component_type != 5126 {
        return Err(format!("Unsupported vertex componentType {component_type}"));
    }
    let Some(view_index) = acc.get("bufferView").and_then(Value::as_u64) else {
        return Ok(vec![vec![0.0; components]; count]);
    };
    let view = buffer_view(gltf, view_index as usize)?;
    let view_offset = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let acc_offset = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let tight = components * 4;
    let stride = view.get("byteStride").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(tight);
    let start = view_offset + acc_offset;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = start + i * stride;
        let mut values = Vec::with_capacity(components);
        for c in 0..components {
            let at = base + c * 4;
            let slice = gltf.bin.get(at..at + 4).ok_or_else(|| "GLB buffer is truncated".to_string())?;
            values.push(f64::from(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])));
        }
        out.push(values);
    }
    Ok(out)
}

fn read_index_accessor(gltf: &Gltf, index: usize) -> Result<Vec<u32>, String> {
    let acc = accessor(gltf, index)?;
    let count = acc.get("count").and_then(Value::as_u64).ok_or("accessor count")? as usize;
    let component_type = acc.get("componentType").and_then(Value::as_u64).unwrap_or(5125);
    let size = component_size(component_type).ok_or("unsupported index component type")?;
    let Some(view_index) = acc.get("bufferView").and_then(Value::as_u64) else {
        return Ok(vec![0; count]);
    };
    let view = buffer_view(gltf, view_index as usize)?;
    let view_offset = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let acc_offset = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = view.get("byteStride").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(size);
    let start = view_offset + acc_offset;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = start + i * stride;
        let slice = gltf.bin.get(at..at + size).ok_or_else(|| "GLB index buffer is truncated".to_string())?;
        let value = match component_type {
            5121 => u32::from(slice[0]),
            5123 => u32::from(u16::from_le_bytes([slice[0], slice[1]])),
            5125 => u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]),
            _ => return Err("unsupported index component type".to_string()),
        };
        out.push(value);
    }
    Ok(out)
}

fn parse_materials(gltf: &Gltf) -> Vec<MaterialRef> {
    let mut out = Vec::new();
    let Some(materials) = gltf.json.get("materials").and_then(Value::as_array) else {
        return out;
    };
    for (index, material) in materials.iter().enumerate() {
        let name = material.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        let pbr = material.get("pbrMetallicRoughness");
        let color = pbr
            .and_then(|pbr| pbr.get("baseColorFactor"))
            .and_then(Value::as_array)
            .map(|factors| {
                let channel = |i: usize| -> u32 {
                    (factors.get(i).and_then(Value::as_f64).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u32
                };
                (channel(0) << 16) | (channel(1) << 8) | channel(2)
            })
            .unwrap_or(0xffffff);
        let metalness = pbr.and_then(|pbr| pbr.get("metallicFactor")).and_then(Value::as_f64).unwrap_or(1.0);
        let roughness = pbr.and_then(|pbr| pbr.get("roughnessFactor")).and_then(Value::as_f64).unwrap_or(1.0);
        let mut parsed = Material::new(&name, color).with_metalness(metalness, roughness);
        if material.get("emissiveFactor").is_some() {
            parsed.emissive = 0x000000;
        }
        let _ignored = index;
        out.push(material_ref(parsed));
    }
    out
}

fn parse_primitive(gltf: &Gltf, primitive: &Value) -> Result<Geometry, String> {
    let attributes = primitive.get("attributes").ok_or("primitive attributes")?;
    let position_index = attributes.get("POSITION").and_then(Value::as_u64).ok_or("primitive POSITION")? as usize;
    let positions =
        read_float_accessor(gltf, position_index, 3)?.into_iter().map(|v| [v[0], v[1], v[2]]).collect::<Vec<_>>();
    let normals = match attributes.get("NORMAL").and_then(Value::as_u64) {
        Some(index) => Some(
            read_float_accessor(gltf, index as usize, 3)?.into_iter().map(|v| [v[0], v[1], v[2]]).collect::<Vec<_>>(),
        ),
        None => None,
    };
    let uvs = match attributes.get("TEXCOORD_0").and_then(Value::as_u64) {
        Some(index) => {
            Some(read_float_accessor(gltf, index as usize, 2)?.into_iter().map(|v| [v[0], v[1]]).collect::<Vec<_>>())
        }
        None => None,
    };
    let index = match primitive.get("indices").and_then(Value::as_u64) {
        Some(index) => Some(read_index_accessor(gltf, index as usize)?),
        None => None,
    };
    Ok(Geometry::from_attributes(positions, normals, uvs, index))
}

fn parse_node_tree(gltf: &Gltf, index: usize) -> Result<NodeRef, String> {
    let nodes = gltf.json.get("nodes").and_then(Value::as_array).ok_or("nodes")?;
    parse_node(gltf, nodes, index)
}

fn parse_node(gltf: &Gltf, nodes: &[Value], index: usize) -> Result<NodeRef, String> {
    let node = nodes.get(index).ok_or_else(|| format!("Missing node {index}"))?;
    let name = node.get("name").and_then(Value::as_str).unwrap_or("");
    let parsed = if let Some(mesh_index) = node.get("mesh").and_then(Value::as_u64) {
        let mesh = gltf.json.get("meshes").and_then(|meshes| meshes.get(mesh_index as usize)).ok_or("mesh")?;
        let primitives = mesh.get("primitives").and_then(Value::as_array).ok_or("primitives")?;
        if primitives.len() == 1 {
            let primitive = &primitives[0];
            let geometry = parse_primitive(gltf, primitive)?;
            let material = primitive
                .get("material")
                .and_then(Value::as_u64)
                .and_then(|material| gltf.materials.get(material as usize).cloned())
                .unwrap_or_else(|| material_ref(Material::new("", 0xffffff)));
            create_mesh(name, geometry, material)
        } else {
            let group = create_group(name);
            for (i, primitive) in primitives.iter().enumerate() {
                let geometry = parse_primitive(gltf, primitive)?;
                let material = primitive
                    .get("material")
                    .and_then(Value::as_u64)
                    .and_then(|material| gltf.materials.get(material as usize).cloned())
                    .unwrap_or_else(|| material_ref(Material::new("", 0xffffff)));
                let child = create_mesh(&format!("{name}_{i}"), geometry, material);
                group.add(&child);
            }
            group
        }
    } else {
        create_group(name)
    };
    if let Some(matrix) = node.get("matrix").and_then(Value::as_array)
        && matrix.len() == 16
    {
        let mut elements = [0.0f64; 16];
        for (i, value) in matrix.iter().enumerate() {
            elements[i] = value.as_f64().unwrap_or(0.0);
        }
        let world = Matrix4::from_array(elements);
        let position = Vec3::new(world.elements[12], world.elements[13], world.elements[14]);
        let scale = Vec3::new(
            Vec3::new(world.elements[0], world.elements[1], world.elements[2]).length(),
            Vec3::new(world.elements[4], world.elements[5], world.elements[6]).length(),
            Vec3::new(world.elements[8], world.elements[9], world.elements[10]).length(),
        );
        let mut rotation = world;
        let _ignored = rotation.extract_rotation();
        parsed.set_position(position);
        parsed.set_quaternion(Quaternion::from_rotation_matrix(&rotation));
        parsed.borrow_mut().scale = scale;
    } else {
        if let Some(translation) = node.get("translation").and_then(Value::as_array)
            && translation.len() == 3
        {
            parsed.set_position(Vec3::new(
                translation[0].as_f64().unwrap_or(0.0),
                translation[1].as_f64().unwrap_or(0.0),
                translation[2].as_f64().unwrap_or(0.0),
            ));
        }
        if let Some(rotation) = node.get("rotation").and_then(Value::as_array)
            && rotation.len() == 4
        {
            parsed.set_quaternion(Quaternion::new(
                rotation[0].as_f64().unwrap_or(0.0),
                rotation[1].as_f64().unwrap_or(0.0),
                rotation[2].as_f64().unwrap_or(0.0),
                rotation[3].as_f64().unwrap_or(1.0),
            ));
        }
        if let Some(scale) = node.get("scale").and_then(Value::as_array)
            && scale.len() == 3
        {
            parsed.borrow_mut().scale = Vec3::new(
                scale[0].as_f64().unwrap_or(1.0),
                scale[1].as_f64().unwrap_or(1.0),
                scale[2].as_f64().unwrap_or(1.0),
            );
        }
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            if let Some(child_index) = child.as_u64() {
                let child_node = parse_node(gltf, nodes, child_index as usize)?;
                parsed.add(&child_node);
            }
        }
    }
    Ok(parsed)
}

/// Parses a GLB byte buffer into a scene root. `url` is reported in errors only; bundled models
/// embed their resources.
pub fn parse_glb(data: &[u8], url: &str) -> Result<NodeRef, String> {
    if data.len() < 12 {
        return Err(format!("{url}: GLB is too short"));
    }
    let magic = read_u32_le(data, 0).ok_or("GLB header")?;
    let version = read_u32_le(data, 4).ok_or("GLB header")?;
    if magic != GLB_MAGIC || version != 2 {
        return Err(format!("{url}: not a glTF 2.0 binary"));
    }
    let mut offset = 12usize;
    let mut json: Option<Value> = None;
    let mut bin = Vec::new();
    while offset + 8 <= data.len() {
        let chunk_length = read_u32_le(data, offset).ok_or("chunk length")? as usize;
        let chunk_type = read_u32_le(data, offset + 4).ok_or("chunk type")?;
        let start = offset + 8;
        let end = start.saturating_add(chunk_length);
        let chunk = data.get(start..end).ok_or_else(|| format!("{url}: truncated GLB chunk"))?;
        if chunk_type == CHUNK_JSON && json.is_none() {
            json = Some(serde_json::from_slice(chunk).map_err(|error| format!("{url}: invalid glTF JSON: {error}"))?);
        } else if chunk_type == CHUNK_BIN && bin.is_empty() {
            bin = chunk.to_vec();
        }
        offset = end;
    }
    let json = json.ok_or_else(|| format!("{url}: GLB has no JSON chunk"))?;
    let mut gltf = Gltf { json, bin, materials: Vec::new() };
    gltf.materials = parse_materials(&gltf);
    let scene_index = gltf.json.get("scene").and_then(Value::as_u64).unwrap_or(0) as usize;
    let roots = gltf
        .json
        .get("scenes")
        .and_then(|scenes| scenes.get(scene_index))
        .and_then(|scene| scene.get("nodes"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let root = create_group("");
    for root_index in roots {
        if let Some(index) = root_index.as_u64() {
            let node = parse_node_tree(&gltf, index as usize)?;
            root.add(&node);
        }
    }
    Ok(root)
}

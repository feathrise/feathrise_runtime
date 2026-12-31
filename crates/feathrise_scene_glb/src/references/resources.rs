//! 检查有确定语义的资源索引，保留未知扩展和作者 extras，绝不按字段名猜测其中的数字。
use super::{array, graph::Graph, index, node_index};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn fields(doc: &Value, obj: &Value, at: &str, keys: &[(&str, &str)]) -> Result<(), String> {
    for &(key, kind) in keys {
        if let Some(v) = obj.get(key) {
            index(v, array(doc, kind)?.len(), &format!("{at}.{key}"), kind)?;
        }
    }
    Ok(())
}

fn attributes(doc: &Value, attrs: &Value, at: &str) -> Result<(), String> {
    let count = array(doc, "accessors")?.len();
    for (key, value) in attrs.as_object().ok_or_else(|| format!("GLB {at} 无效"))? {
        index(value, count, &format!("{at}.{key}"), "accessors")?;
    }
    Ok(())
}

pub(super) fn validate(doc: &Value, graph: &Graph) -> Result<(), String> {
    let nodes = array(doc, "nodes")?;
    let skins = array(doc, "skins")?;
    let lights = array(&doc["extensions"]["KHR_lights_punctual"], "lights")?.len();
    let mut skinned = HashMap::<usize, HashSet<usize>>::new();
    for (i, node) in nodes.iter().enumerate() {
        let at = format!("nodes[{i}]");
        fields(
            doc,
            node,
            &at,
            &[("mesh", "meshes"), ("skin", "skins"), ("camera", "cameras")],
        )?;
        if let Some(skin) = node["skin"].as_u64() {
            skinned.entry(graph.roots[i]).or_default().insert(skin as usize);
        }
        if let Some(light) = node["extensions"].get("KHR_lights_punctual") {
            index(
                &light["light"],
                lights,
                &format!("{at}.extensions.KHR_lights_punctual.light"),
                "lights",
            )?;
        }
        if let Some(inst) = node["extensions"].get("EXT_mesh_gpu_instancing") {
            attributes(
                doc,
                &inst["attributes"],
                &format!("{at}.extensions.EXT_mesh_gpu_instancing.attributes"),
            )?;
        }
        for lod in array(&node["extensions"]["MSFT_lod"], "ids")? {
            node_index(lod, nodes, &format!("{at}.extensions.MSFT_lod.ids"))?;
        }
    }
    for (i, skin) in skins.iter().enumerate() {
        let at = format!("skins[{i}]");
        fields(doc, skin, &at, &[("inverseBindMatrices", "accessors")])?;
        if let Some(skeleton) = skin.get("skeleton") {
            node_index(skeleton, nodes, &format!("{at}.skeleton"))?;
        }
        for (j, joint) in array(skin, "joints")?.iter().enumerate() {
            node_index(joint, nodes, &format!("{at}.joints[{j}]"))?;
        }
    }
    if !skinned.is_empty() {
        for (i, scene) in array(doc, "scenes")?.iter().enumerate() {
            let roots = array(scene, "nodes")?
                .iter()
                .map(|v| v.as_u64().expect("已校验根") as usize)
                .collect();
            check_scene_skins(skins, &skinned, graph, &roots, &format!("scenes[{i}]"))?;
        }
    }
    check_author_nodes(doc, nodes)?;
    check_meshes(doc)?;
    check_materials(doc)?;
    for (i, a) in array(doc, "accessors")?.iter().enumerate() {
        let at = format!("accessors[{i}]");
        fields(doc, a, &at, &[("bufferView", "bufferViews")])?;
        if let Some(sparse) = a.get("sparse") {
            for field in ["indices", "values"] {
                index(
                    &sparse[field]["bufferView"],
                    array(doc, "bufferViews")?.len(),
                    &format!("{at}.sparse.{field}.bufferView"),
                    "bufferViews",
                )?;
            }
        }
    }
    for (i, view) in array(doc, "bufferViews")?.iter().enumerate() {
        fields(doc, view, &format!("bufferViews[{i}]"), &[("buffer", "buffers")])?;
        for ext in ["EXT_meshopt_compression", "KHR_meshopt_compression"] {
            if let Some(data) = view["extensions"].get(ext) {
                index(
                    &data["buffer"],
                    array(doc, "buffers")?.len(),
                    &format!("bufferViews[{i}].extensions.{ext}.buffer"),
                    "buffers",
                )?;
            }
        }
    }
    Ok(())
}

// 加载器逐场景建立实体表，关节仅在全局表中存在仍会导致跨场景查找失败。
fn check_scene_skins(
    skins: &[Value],
    skinned: &HashMap<usize, HashSet<usize>>,
    graph: &Graph,
    roots: &HashSet<usize>,
    at: &str,
) -> Result<(), String> {
    let mut checked = HashSet::new();
    for s in roots.iter().filter_map(|r| skinned.get(r)).flatten() {
        if !checked.insert(s) {
            continue;
        }
        let skin = &skins[*s];
        for joint in array(skin, "joints")?.iter().chain(skin.get("skeleton")) {
            let n = joint.as_u64().expect("已校验关节") as usize;
            if !roots.contains(&graph.roots[n]) {
                return Err(format!("GLB {at} 中 skins[{s}] 的骨架或关节 nodes[{n}] 不可达"));
            }
        }
    }
    Ok(())
}

// 骨架配方和集合也能持有已移出场景的节点。复用 SDK 对约束、极向和碰撞体端点的遍历。
fn check_author_nodes(doc: &Value, nodes: &[Value]) -> Result<(), String> {
    let rig = feathrise_scene_data::rig::RigDefinition::decode(doc)?;
    let invalid = |i: usize| {
        nodes
            .get(i)
            .is_none_or(|n| n["extras"]["feathrise_empty_placement_slot"] == true)
    };
    if rig.controllers.iter().copied().any(invalid) || rig.references(invalid) {
        return Err("GLB extras.feathriseRig 的控制骨、约束或碰撞体引用不存在或已回收的节点".into());
    }
    let Some(collections) = doc["extras"].get("feathriseBoneCollections") else {
        return Ok(());
    };
    let groups = array(collections, "groups")?;
    if let Some(solo) = collections.get("solo").filter(|v| !v.is_null()) {
        index(solo, groups.len(), "extras.feathriseBoneCollections.solo", "groups")?;
    }
    for (i, group) in groups.iter().enumerate() {
        for n in array(group, "nodes")? {
            node_index(n, nodes, &format!("extras.feathriseBoneCollections.groups[{i}].nodes"))?;
        }
    }
    Ok(())
}

fn check_meshes(doc: &Value) -> Result<(), String> {
    let variants = array(&doc["extensions"]["KHR_materials_variants"], "variants")?.len();
    for (m, mesh) in array(doc, "meshes")?.iter().enumerate() {
        for (p, prim) in array(mesh, "primitives")?.iter().enumerate() {
            let at = format!("meshes[{m}].primitives[{p}]");
            fields(doc, prim, &at, &[("material", "materials"), ("indices", "accessors")])?;
            if let Some(attrs) = prim.get("attributes") {
                attributes(doc, attrs, &format!("{at}.attributes"))?;
            }
            for (t, attrs) in array(prim, "targets")?.iter().enumerate() {
                attributes(doc, attrs, &format!("{at}.targets[{t}]"))?;
            }
            let ext = &prim["extensions"];
            if let Some(draco) = ext.get("KHR_draco_mesh_compression") {
                index(
                    &draco["bufferView"],
                    array(doc, "bufferViews")?.len(),
                    &format!("{at}.extensions.KHR_draco_mesh_compression.bufferView"),
                    "bufferViews",
                )?;
            }
            for (i, mapping) in array(&ext["KHR_materials_variants"], "mappings")?.iter().enumerate() {
                let at = format!("{at}.extensions.KHR_materials_variants.mappings[{i}]");
                index(
                    &mapping["material"],
                    array(doc, "materials")?.len(),
                    &format!("{at}.material"),
                    "materials",
                )?;
                for value in array(mapping, "variants")? {
                    index(value, variants, &format!("{at}.variants"), "variants")?;
                }
            }
        }
    }
    Ok(())
}

fn check_materials(doc: &Value) -> Result<(), String> {
    let textures = array(doc, "textures")?;
    let images = array(doc, "images")?;
    for (i, img) in images.iter().enumerate() {
        fields(doc, img, &format!("images[{i}]"), &[("bufferView", "bufferViews")])?;
    }
    for (i, tex) in textures.iter().enumerate() {
        let at = format!("textures[{i}]");
        fields(doc, tex, &at, &[("source", "images"), ("sampler", "samplers")])?;
        for name in [
            "KHR_texture_basisu",
            "EXT_texture_webp",
            "EXT_texture_avif",
            "MSFT_texture_dds",
        ] {
            if let Some(ext) = tex["extensions"].get(name) {
                index(
                    &ext["source"],
                    images.len(),
                    &format!("{at}.extensions.{name}.source"),
                    "images",
                )?;
            }
        }
    }
    for (m, material) in array(doc, "materials")?.iter().enumerate() {
        let slots = |obj: &Value, path: &str| -> Result<(), String> {
            for (slot, info) in obj.as_object().into_iter().flatten() {
                if slot.ends_with("Texture") {
                    index(
                        &info["index"],
                        textures.len(),
                        &format!("materials[{m}]{path}.{slot}.index"),
                        "textures",
                    )?;
                }
            }
            Ok(())
        };
        slots(material, "")?;
        slots(&material["pbrMetallicRoughness"], ".pbrMetallicRoughness")?;
        for (name, ext) in material["extensions"].as_object().into_iter().flatten() {
            if name.starts_with("KHR_materials_") && crate::known_glb_extension(name) {
                slots(ext, &format!(".extensions.{name}"))?;
            }
        }
    }
    Ok(())
}

use super::*;
use super::super::tests::{PATH, dock};

fn fixture() -> Vec<u8> {
    write_scene_placements_glb(&dock(), PATH, None).unwrap()
}

/// 只读旧工程。SDK 不依赖任何游戏仓路径，实际场景目录由验收方指定。
#[test]
#[ignore = "需指定 FEATHRISE_TEST_SCENES 场景目录"]
fn read_existing_scene_corpus_without_losing_any_active_recipe() {
    let root = std::env::var_os("FEATHRISE_TEST_SCENES").expect("缺少场景目录");
    let mut count = 0;
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path().join("scene.glb");
        if !path.is_file() { continue; }
        let bytes = std::fs::read(&path).unwrap();
        let (document, _) = read_chunks(&bytes).unwrap();
        let key = format!("scenes/{}/scene.glb", path.parent().unwrap().file_name().unwrap().to_string_lossy());
        let placements = read_scene_placements(&bytes, &key).unwrap_or_else(|e| panic!("{key}：{e}"));
        let mut active = 0;
        let nodes = array(&document, "nodes").unwrap();
        let scene = document["scene"].as_u64().unwrap_or(0) as usize;
        let mut reachable = HashSet::new();
        visit_nodes(nodes, array(&document["scenes"][scene], "nodes").unwrap(), |node, _| {
            reachable.insert(std::ptr::from_ref(node));
            Ok(())
        }).unwrap();
        for (index, node) in nodes.iter().enumerate() {
            if node["extras"].get(BUILTIN_RECIPE).is_none() { continue; }
            if !reachable.contains(&std::ptr::from_ref(node)) {
                assert!(read_scene_author_mesh_node(&bytes, index).is_err(), "{key}：断开节点 {index} 不应恢复");
                continue;
            }
            let record = read_scene_author_mesh_node(&bytes, index).unwrap().unwrap_or_else(|| panic!("{key}：配方 {index} 失效"));
            assert!(placements.placements.contains(&record), "{key}：配方与摆放不一致");
            active += 1;
        }
        println!("{key}：{} 个摆放，{active} 个活动配方", placements.placements.len());
        count += 1;
    }
    assert!(count > 0);
}

#[test]
fn all_discrete_material_values_round_trip_through_standard_pbr() {
    let mut document = json!({});
    for roughness_milli in 0..=1000 {
        let channel = roughness_milli as u8;
        let color_srgb = [channel, !channel, channel.rotate_left(1)];
        let target = ScenePlacementAssetTarget::Cuboid { size_mm: [1; 3], color_srgb, roughness_milli, collision: false };
        let index = append_builtin_material(&mut document, &target).unwrap();
        let stored = document["materials"][index].to_string();
        assert_eq!(material(&serde_json::from_str(&stored).unwrap()).unwrap(), (color_srgb, roughness_milli));
    }
    assert_eq!(material(&json!({})).unwrap(), ([255; 3], 1000));
}

#[test]
fn standard_pbr_edit_keeps_author_geometry_and_rebuilds_generated_uv_after_reshaping() {
    let original = fixture();
    let (mut document, bin) = read_chunks(&original).unwrap();
    let recipe: Value = serde_json::from_str(document["nodes"][1]["extras"][BUILTIN_RECIPE].as_str().unwrap()).unwrap();
    assert_eq!(recipe, json!({"kind":"cuboid","size_mm":[26500,1200,46000],"collision":true}));
    document["materials"][0]["doubleSided"] = json!(true);
    let pbr = &mut document["materials"][0]["pbrMetallicRoughness"];
    pbr["baseColorFactor"] = json!([CHANNELS[10], CHANNELS[128], CHANNELS[255], 0.5]);
    pbr["roughnessFactor"] = json!(0.123);
    // 模拟只改标准 PBR、未刷新 Feathrise 摘要。
    let bytes = write_chunks(&document, bin).unwrap();
    let mut draft = read_scene_placements(&bytes, PATH).unwrap();
    let before = read_scene_author_mesh_node(&bytes, 1).unwrap().unwrap().asset_target;
    assert_eq!(before, draft.placements[0].asset_target);
    assert_eq!(builtin_material(&before), ([10, 128, 255], 123, true));
    let after = before.with_editable_geometry(before.editable_geometry().unwrap()).unwrap();
    assert!(!is_cuboid(&after));
    draft.placements[0].asset_target = after.clone();
    let changed = replace_scene_author_placements(&bytes, PATH, &draft).unwrap().unwrap();
    assert_eq!(read_scene_author_mesh_node(&changed, 1).unwrap().unwrap().asset_target, after);
    let (new, new_bin) = read_chunks(&changed).unwrap();
    assert!(new_bin.starts_with(bin));
    let mesh = index(&new["nodes"][1]["mesh"]).unwrap();
    let part = &new["meshes"][mesh]["primitives"][0];
    assert_eq!(new["materials"][index(&part["material"]).unwrap()]["doubleSided"], true);
    assert_ne!(part["attributes"]["TEXCOORD_0"], document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"]);
    assert_eq!(new["materials"][index(&part["material"]).unwrap()]["pbrMetallicRoughness"]["baseColorFactor"][3], 0.5);
}

#[test]
fn legacy_recipe_without_uv_migrates_only_after_verification() {
    let original = fixture();
    let (mut document, bin) = read_chunks(&original).unwrap();
    let before = dock().placements[0].asset_target.clone();
    let encoded = serde_json::to_string(&before).unwrap();
    document["nodes"][1]["extras"][BUILTIN_RECIPE] = json!(encoded);
    document["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("TEXCOORD_0");
    document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
    let bytes = write_chunks(&document, bin).unwrap();
    assert_eq!(read_scene_author_mesh_node(&bytes, 1).unwrap().unwrap().asset_target, before);
    let upgraded = write_scene_placements_glb(&dock(), PATH, Some(&bytes)).unwrap();
    let (upgraded_doc, upgraded_bin) = read_chunks(&upgraded).unwrap();
    assert!(upgraded_bin.starts_with(bin));
    assert_eq!(upgraded_doc["nodes"][1]["extras"][BUILTIN_RECIPE], encode(&before).unwrap());
    assert_eq!(read_scene_author_mesh_node(&upgraded, 1).unwrap().unwrap().asset_target, before);
    let after = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let updated = replace_scene_author_mesh(&bytes, 1, "bank-floor", &before, &after).unwrap().unwrap();
    let (new, new_bin) = read_chunks(&updated).unwrap();
    assert!(new_bin.starts_with(bin));
    assert_eq!(new["nodes"][1]["extras"][BUILTIN_RECIPE], encode(&after).unwrap());
    assert_eq!(read_scene_author_mesh_node(&updated, 1).unwrap().unwrap().asset_target, after);
    // 旧版与 PBR 冲突时不能重新认领，即使几何摘要已刷新。
    document["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(0.125);
    document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
    let bad = write_chunks(&document, bin).unwrap();
    assert!(replace_scene_author_mesh(&bad, 1, "bank-floor", &before, &after).is_err());
}

#[test]
fn saved_and_rendered_uv_stay_continuous_inside_flat_warped_and_concave_faces() {
    use bevy::{gltf::gltf, mesh::{Mesh, VertexAttributeValues}};
    use feathrise_scene_data::mesh::{EditableMeshGeometry, MeshFace};
    for points in [
        vec![[0,0,0], [0,0,2000], [2000,0,2000], [2000,0,0]],
        vec![[0,0,0], [0,0,2000], [2000,0,2000], [2000,600,0]],
        vec![[0,0,0], [0,0,2000], [1000,0,2000], [1000,0,1000], [2000,0,1000], [2000,0,0]],
    ] {
        let boundary = (0..points.len() as u32).collect::<Vec<_>>();
        let face = MeshFace::new(&boundary).unwrap();
        let geometry = EditableMeshGeometry::from_open_surface(points, vec![face]).unwrap();
        let mut scene = dock();
        scene.placements[0].asset_target = ScenePlacementAssetTarget::EditableMesh {
            geometry: geometry.clone(), color_srgb: [150,130,120], roughness_milli: 700, collision: true,
        };
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let file = gltf::Gltf::from_slice(&bytes).unwrap();
        let part = file.meshes().next().unwrap().primitives().next().unwrap();
        let uv = part.reader(|_| file.blob.as_deref()).read_tex_coords(0).unwrap().into_f32().collect::<Vec<_>>();
        let preview = feathrise_mesh::editable_mesh_mesh(geometry.clone());
        assert_eq!(preview.attribute(Mesh::ATTRIBUTE_UV_0), Some(&VertexAttributeValues::Float32x2(uv.clone())));
        let mut corners = HashMap::new();
        for (triangle, coords) in geometry.triangles().iter().zip(uv.chunks_exact(3)) {
            for (&vertex, &coord) in triangle.iter().zip(coords) {
                assert_eq!(*corners.entry(vertex).or_insert(coord), coord, "三角对角线不能变成 UV 缝");
            }
            let [a,b,c] = [coords[0], coords[1], coords[2]];
            assert!((b[0]-a[0])*(c[1]-a[1]) > (b[1]-a[1])*(c[0]-a[0]), "面内 UV 不得翻转或退化");
        }
        assert_eq!(corners.len(), geometry.vertex_count());
        assert_eq!(read_scene_placements(&bytes, PATH).unwrap().placements, scene.placements);
    }
}

#[test]
fn vertex_table_reorder_is_supported_but_triangle_reorder_cannot_reuse_author_boundaries() {
    let bytes = fixture();
    let (document, bin) = read_chunks(&bytes).unwrap();
    let mut reordered = bin.to_vec();
    let primitive = &document["meshes"][0]["primitives"][0];
    let offset = |reference: &Value| {
        let accessor = &document["accessors"][index(reference).unwrap()];
        index(&document["bufferViews"][index(&accessor["bufferView"]).unwrap()]["byteOffset"]).unwrap()
    };
    for (attribute, width) in [("POSITION", 12), ("NORMAL", 12), ("TEXCOORD_0", 8)] {
        let start = offset(&primitive["attributes"][attribute]);
        reordered[start..start + width * 2].rotate_left(width);
    }
    let start = offset(&primitive["indices"]);
    reordered[start..start + 8].rotate_left(4);
    assert!(scene_has_verified_author_geometry(&document, &reordered).unwrap());
    reordered[start..start + 24].rotate_left(12);
    assert!(!scene_has_verified_author_geometry(&document, &reordered).unwrap());
}

#[test]
fn changed_standard_uv_preserves_source_and_refuses_stale_full_overwrite() {
    let original = fixture();
    let (document, bin) = read_chunks(&original).unwrap();
    let mut changed = bin.to_vec();
    let accessor = index(&document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"]).unwrap();
    let view = index(&document["accessors"][accessor]["bufferView"]).unwrap();
    let offset = index(&document["bufferViews"][view]["byteOffset"]).unwrap();
    changed[offset..offset + 4].copy_from_slice(&0.125f32.to_le_bytes());
    let bytes = write_chunks(&document, &changed).unwrap();
    let scene = read_scene_placements(&bytes, PATH).unwrap();
    assert!(!scene.placements[0].asset_target.is_builtin_mesh());
    assert!(!scene_has_verified_author_geometry(&document, &changed).unwrap());
    assert!(write_scene_placements_glb(&dock(), PATH, Some(&bytes)).is_err());
    let saved = write_scene_placements_glb(&scene, PATH, Some(&bytes)).unwrap();
    let (saved, bin) = read_chunks(&saved).unwrap();
    assert_eq!(bin, changed);
    assert_eq!(saved["nodes"][1]["extras"]["feathrise_builtin_source"], document["nodes"][1]["extras"][BUILTIN_RECIPE]);
    assert!(saved["nodes"][1]["extras"].get(BUILTIN_RECIPE).is_none());
}

#[test]
fn changed_geometry_uv_or_unrepresentable_pbr_cannot_be_overwritten() {
    let original = fixture();
    let (source, bin) = read_chunks(&original).unwrap();
    let before = dock().placements[0].asset_target.clone();
    for field in ["POSITION", "NORMAL", "indices", "TEXCOORD_0", "baseColorFactor", "roughnessFactor", "unknown"] {
        let mut document = source.clone();
        let mut changed = bin.to_vec();
        let pbr = &mut document["materials"][0]["pbrMetallicRoughness"];
        match field {
            "baseColorFactor" => pbr[field][0] = json!(0.12345),
            "roughnessFactor" => pbr[field] = json!(0.56789),
            "unknown" => {
                let value = &mut document["nodes"][1]["extras"][BUILTIN_RECIPE];
                let mut recipe: Value = serde_json::from_str(value.as_str().unwrap()).unwrap();
                recipe["future"] = json!(true);
                *value = json!(recipe.to_string());
            }
            _ => {
                let part = &document["meshes"][0]["primitives"][0];
                let accessor = index(if field == "indices" { &part[field] } else { &part["attributes"][field] }).unwrap();
                let view = index(&document["accessors"][accessor]["bufferView"]).unwrap();
                changed[index(&document["bufferViews"][view]["byteOffset"]).unwrap()] ^= 1;
            }
        }
        // 文件摘要可以被重算，不能代替面角和作者源之间的交叉验证。
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, &changed));
        let bytes = write_chunks(&document, &changed).unwrap();
        assert!(replace_scene_author_mesh(&bytes, 1, "bank-floor", &before, &ScenePlacementAssetTarget::DEFAULT_CUBOID).is_err(), "{field}");
    }
}

//! 注册和实例化共用同一字段表示。只展开公开反射数据，不读取被 reflect(ignore) 隐藏的运行状态。
use super::{EditorAssetPath, EditorPlacementId};
use bevy::{
    prelude::*,
    reflect::{
        ReflectMut, ReflectRef, TypeRegistry,
        enums::{DynamicEnum, DynamicVariant, VariantInfo},
        list::List,
    },
};
use feathrise_scene_content::editor_components::{Field, Kind};
use serde_json::{Value, json};
use std::{any::TypeId, collections::BTreeMap};

fn item_default(list: &dyn List, types: &TypeRegistry) -> Result<Box<dyn Reflect>, String> {
    let ty = list.get_represented_list_info().ok_or("缺少列表类型")?.item_ty();
    types
        .get_type_data::<ReflectDefault>(ty.id())
        .map(ReflectDefault::default)
        .ok_or_else(|| format!("列表元素 {} 需要 #[reflect(Default)]", ty.path()))
}

pub(super) fn describe(value: &dyn PartialReflect, types: &TypeRegistry) -> Result<Field, String> {
    let field = describe_inner(value, types, &mut Vec::new())?;
    field.complete(&mut field.default.clone())?;
    Ok(field)
}

fn describe_inner(
    value: &dyn PartialReflect,
    types: &TypeRegistry,
    stack: &mut Vec<TypeId>,
) -> Result<Field, String> {
    macro_rules! scalar {
        ($ty:ty, $kind:expr) => {
            if let Some(x) = value.try_downcast_ref::<$ty>() {
                return Ok(Field {
                    kind: $kind,
                    default: json!(x),
                });
            }
        };
    }
    macro_rules! integers {
        ($($ty:ty),*) => { $(scalar!($ty, Kind::Integer { min: <$ty>::MIN as i64, max: <$ty>::MAX as u64 });)* };
    }
    integers!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
    scalar!(f32, Kind::Float { single: true });
    scalar!(f64, Kind::Float { single: false });
    scalar!(String, Kind::Text);
    scalar!(bool, Kind::Bool);
    if let Some(path) = value.try_downcast_ref::<EditorAssetPath>() {
        return Ok(Field {
            kind: Kind::AssetPath,
            default: json!(path.0),
        });
    }
    if let Some(id) = value.try_downcast_ref::<EditorPlacementId>() {
        return Ok(Field {
            kind: Kind::PlacementId,
            default: json!(id.0),
        });
    }
    if let Some(color) = value.try_downcast_ref::<Color>() {
        return describe_inner(&color.to_srgba(), types, stack);
    }
    let ty = value
        .get_represented_type_info()
        .ok_or("字段缺少反射类型")?
        .type_id();
    if stack.contains(&ty) {
        return Err("递归结构无法生成有限的属性面板".into());
    }
    stack.push(ty);
    let field = match value.reflect_ref() {
        ReflectRef::Struct(s) => {
            let mut fields = BTreeMap::new();
            let mut defaults = serde_json::Map::new();
            for (name, child) in s.iter_fields() {
                let field = describe_inner(child, types, stack).map_err(|e| format!("{name} · {e}"))?;
                defaults.insert(name.into(), field.default.clone());
                fields.insert(name.into(), field);
            }
            Field {
                kind: Kind::Group(fields),
                default: Value::Object(defaults),
            }
        }
        ReflectRef::Enum(e) => {
            let info = e.get_represented_enum_info().ok_or("缺少枚举信息")?;
            if !info.iter().all(|v| matches!(v, VariantInfo::Unit(_))) {
                return Err("目前只支持不带数据的枚举".into());
            }
            Field {
                kind: Kind::Choice(info.variant_names().iter().map(|s| s.to_string()).collect()),
                default: json!(e.variant_name()),
            }
        }
        ReflectRef::List(list) => {
            let item = item_default(list, types)?;
            let element = describe_inner(item.as_partial_reflect(), types, stack)?;
            let items = list
                .iter()
                .map(|v| describe_inner(v, types, stack).map(|f| f.default))
                .collect::<Result<Vec<_>, _>>()?;
            Field {
                kind: Kind::List(Box::new(element)),
                default: Value::Array(items),
            }
        }
        _ => {
            return Err(format!(
                "不支持 {}，可用 #[reflect(ignore)] 排除运行时字段",
                value.reflect_type_path()
            ));
        }
    };
    stack.pop();
    Ok(field)
}

/// 在临时 T 上完成全部赋值，校验失败不向实体写入半个组件。
pub(super) fn apply(
    target: &mut dyn PartialReflect,
    types: &TypeRegistry,
    value: &Value,
) -> Result<(), String> {
    macro_rules! set_scalar {
        ($($ty:ty),*) => { $(if let Some(x) = target.try_downcast_mut::<$ty>() {
            *x = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            return Ok(());
        })* };
    }
    set_scalar!(
        bool, String, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64
    );
    if let Some(path) = target.try_downcast_mut::<EditorAssetPath>() {
        path.0 = value.as_str().ok_or("资源路径无效")?.into();
        return Ok(());
    }
    if let Some(id) = target.try_downcast_mut::<EditorPlacementId>() {
        id.0 = value.as_str().ok_or("对象 ID 无效")?.into();
        return Ok(());
    }
    if let Some(color) = target.try_downcast_mut::<Color>() {
        let mut rgba = color.to_srgba();
        apply(&mut rgba, types, value)?;
        *color = Color::Srgba(rgba);
        return Ok(());
    }
    match target.reflect_mut() {
        ReflectMut::Struct(s) => {
            for i in 0..s.field_len() {
                let item = &value[s.name_at(i).ok_or("缺少字段名")?];
                apply(s.field_at_mut(i).ok_or("缺少字段")?, types, item)?;
            }
        }
        ReflectMut::List(list) => {
            list.drain();
            for item in value.as_array().ok_or("列表无效")? {
                let mut child = item_default(list, types)?;
                apply(child.as_partial_reflect_mut(), types, item)?;
                list.push(child.into_partial_reflect());
            }
        }
        ReflectMut::Enum(e) => {
            let choice = DynamicEnum::new(value.as_str().ok_or("枚举项无效")?, DynamicVariant::Unit);
            e.try_apply(&choice).map_err(|e| e.to_string())?;
        }
        _ => return Err("无法写入反射字段".into()),
    }
    Ok(())
}

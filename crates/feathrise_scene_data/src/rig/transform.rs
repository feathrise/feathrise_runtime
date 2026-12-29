//! GLB 编辑和父子、复制约束共用局部变换分解，拒绝无法用 TRS 还原的剪切。
use crate::two_bone::PoseChain;
use bevy::prelude::*;

pub fn checked_trs(mut transform: Transform) -> Result<Transform, String> {
    let length = transform.rotation.length_squared();
    if !transform.translation.is_finite()
        || !transform.scale.is_finite()
        || !length.is_finite()
        || length < f32::MIN_POSITIVE
    {
        return Err("GLB 节点的局部变换无效".into());
    }
    transform.rotation = transform.rotation.normalize();
    Ok(transform)
}

pub fn decompose(matrix: Mat4) -> Result<Transform, String> {
    if !matrix.is_finite() {
        return Err("节点变换超出有限浮点范围".into());
    }
    if matrix.determinant() == 0.0 {
        return Err("节点含零缩放，无法重新分解局部坐标".into());
    }
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let transform = checked_trs(Transform {
        scale,
        rotation,
        translation,
    })?;
    let restored = transform.to_matrix().to_cols_array();
    if !matrix
        .to_cols_array()
        .into_iter()
        .zip(restored)
        .all(|(input, output)| (input - output).abs() <= 1.0e-5 * input.abs().max(1.0))
    {
        return Err("当前变换包含无法用 GLB 节点表示的剪切".into());
    }
    Ok(transform)
}

/// 双骨 IK 的手柄和计划都只读取两级直属父骨。语义关节间含辅助节点时使用 solve_world。
pub fn pose_chain(
    end: usize,
    local: &[Transform],
    world: &[Mat4],
    root: Mat4,
    parent: impl Fn(usize) -> Option<usize>,
    editable: impl Fn(usize) -> bool,
) -> Result<PoseChain, String> {
    let ancestor = |i| parent(i).ok_or("请选择手腕、脚掌等具有两级父骨的末端");
    let middle = ancestor(end)?;
    let upper = ancestor(middle)?;
    let nodes = [upper, middle, end];
    if nodes.iter().any(|&i| i >= local.len() || !editable(i)) {
        return Err("IK 关节缺少可编辑的局部变换".into());
    }
    let parent = match parent(upper) {
        Some(i) => *world.get(i).ok_or("IK 上段的父空间缺失")?,
        None => root,
    };
    let chain = PoseChain { nodes, local: nodes.map(|i| local[i]), parent };
    chain.validate()?;
    Ok(chain)
}

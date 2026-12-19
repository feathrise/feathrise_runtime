//! 地形植被密度的单点作者组解析。
use crate::SceneVegetationAuthorGroupMode;

/// 密度之外的稳定层参数；同一组内数组顺序就是作者目录顺序。
#[derive(Clone, Copy)]
pub struct VegetationGroupLayer { pub priority: i32, pub weight: f32 }

/// 组规则唯一实现，二维编译和检查器均使用同一水填充及稳定覆盖选择。
#[allow(clippy::too_many_arguments)]
pub fn resolve_vegetation_group(mode: SceneVegetationAuthorGroupMode, capacity: f32,
    threshold: f32, seed: u64, cell_meters: f32, layers: &[VegetationGroupLayer],
    demands: &[f32], output: &mut [f32], position: [f32; 2]) {
    assert_eq!(layers.len(), demands.len());
    assert_eq!(output.len(), demands.len());
    output.fill(0.);
    match mode {
        SceneVegetationAuthorGroupMode::Additive => output.copy_from_slice(demands),
        SceneVegetationAuthorGroupMode::WeightedPartition => {
            let mut remaining = capacity.clamp(0., 1.);
            let mut priorities: Vec<_> = layers.iter().map(|l| l.priority).collect();
            priorities.sort_unstable_by(|a,b| b.cmp(a)); priorities.dedup();
            for priority in priorities {
                if remaining <= f32::EPSILON { break; }
                let tier: Vec<_> = layers.iter().enumerate().filter_map(|(i,l)|
                    (l.priority == priority && demands[i] > 0.).then_some(i)).collect();
                let total: f32 = tier.iter().map(|&i| demands[i]).sum();
                if total <= remaining + f32::EPSILON {
                    for i in tier { output[i] = demands[i]; }
                    remaining = (remaining-total).max(0.); continue;
                }
                let mut active = tier.clone();
                for _ in 0..=tier.len() {
                    if active.is_empty() || remaining <= f32::EPSILON { break; }
                    let total_weight: f32 = active.iter().map(|&i| demands[i]*layers[i].weight).sum();
                    if total_weight <= f32::EPSILON { break; }
                    let mut consumed = 0.; let mut next = Vec::with_capacity(active.len());
                    for &i in &active {
                        let share = remaining*demands[i]*layers[i].weight/total_weight;
                        let assigned = share.min((demands[i]-output[i]).max(0.));
                        output[i] += assigned; consumed += assigned;
                        if output[i]+f32::EPSILON < demands[i] { next.push(i); }
                    }
                    remaining = (remaining-consumed).max(0.);
                    if consumed <= f32::EPSILON { break; }
                    active = next;
                }
                break; // 当前优先级已消费全部剩余容量，低优先级不得重新分配。
            }
        }
        SceneVegetationAuthorGroupMode::PriorityOverride => {
            let Some(priority) = layers.iter().enumerate().filter_map(|(i,l)|
                (demands[i] > threshold).then_some(l.priority)).max() else { return; };
            let candidates: Vec<_> = layers.iter().enumerate().filter_map(|(i,l)|
                (l.priority == priority && demands[i] > threshold).then_some(i)).collect();
            let total: f32 = candidates.iter().map(|&i| demands[i]*layers[i].weight).sum();
            let x = (position[0]/cell_meters).floor() as i64;
            let z = (position[1]/cell_meters).floor() as i64;
            let mut hash = seed ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (z as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            hash ^= hash >> 30; hash = hash.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            hash ^= hash >> 27; hash = hash.wrapping_mul(0x94D0_49BB_1331_11EB); hash ^= hash >> 31;
            let mut cursor = ((hash >> 40) as f32)/((1u32 << 24) as f32)*total;
            let mut winner = *candidates.last().expect("最高优先级保证非空");
            for &i in &candidates {
                let span = demands[i]*layers[i].weight;
                if cursor < span { winner = i; break; }
                cursor -= span;
            }
            output[winner] = demands[winner]; // 取得所有权仍保留原需求，不把小密度放大到一。
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weighted_tiers_do_not_amplify_demand_and_priority_claims_are_stable() {
        // 小需求拥有更高权重，初次分配超过自身需求后应把余额交还同优先级的大需求。
        let layers = [VegetationGroupLayer{priority:3,weight:4.},VegetationGroupLayer{priority:3,weight:1.},VegetationGroupLayer{priority:0,weight:1.}];
        let mut out=[0.;3];
        resolve_vegetation_group(SceneVegetationAuthorGroupMode::WeightedPartition,0.6,0.,7,8.,&layers,&[0.1,0.8,1.],&mut out,[-2.,3.]);
        assert!((out[0]-0.1).abs()<1e-6); assert!((out[1]-0.5).abs()<1e-6); assert_eq!(out[2],0.);
        resolve_vegetation_group(SceneVegetationAuthorGroupMode::PriorityOverride,1.,0.,7,8.,&layers,&[0.1,0.8,1.],&mut out,[-2.,3.]);
        let first=out;
        resolve_vegetation_group(SceneVegetationAuthorGroupMode::PriorityOverride,1.,0.,7,8.,&layers,&[0.1,0.8,1.],&mut out,[-2.,3.]);
        assert_eq!(out,first); assert_eq!(out.iter().filter(|p| **p>0.).count(),1); assert_eq!(out[2],0.);
    }
}

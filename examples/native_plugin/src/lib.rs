//! 只有会话计数的中性作者插件，不写工程文件、不冒充保存成功。
use feathrise_plugin_api::{Action, NativeTool, Request, SessionConfig, Snapshot};
pub struct CounterTool { count: u64 }
impl NativeTool for CounterTool {
    fn create(config: SessionConfig) -> Result<Self, String> {
        if config.plugin_id != "example.counter" { return Err("示例插件身份不匹配".into()); }
        Ok(Self { count: 0 })
    }
    fn request(&mut self, request: Request) -> Snapshot {
        if let Request::Action { action, .. } = request && action == "increment" {
            self.count = self.count.saturating_add(1);
        }
        Snapshot {
            plugin_id: "example.counter".into(), tool: "计数示例".into(), revision: self.count,
            status: format!("本次会话计数：{}", self.count),
            actions: vec![Action { id: "increment".into(), label: "增加一次".into(), enabled: true }],
            ..Default::default()
        }
    }
}
feathrise_plugin_api::export_plugin!(CounterTool, embedded);
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_metadata_matches_the_embedded_section() {
        use feathrise_plugin_api::{INVALID, MAX_METADATA_BYTES, MetadataEntry, OK,
            decode_plugin_metadata, validate_current_platform};
        use std::ffi::c_void;

        // 宿主只接受一次同步回调。跨 ABI 的字节在回调返回前复制，沿用公开解码器。
        unsafe extern "C" fn receive(context: *mut c_void, bytes: *const u8, len: usize) -> i32 {
            if context.is_null() || bytes.is_null() || len > MAX_METADATA_BYTES {
                return INVALID;
            }
            // context 只由下方同步调用传入，指向仍存活的 replies。示例导出函数借出静态节。
            let replies = unsafe { &mut *context.cast::<Vec<Vec<u8>>>() };
            replies.push(unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec());
            OK
        }

        let mut replies = Vec::<Vec<u8>>::new();
        let getter: MetadataEntry = feathrise_plugin_metadata_v1;
        let code = unsafe { getter(std::ptr::from_mut(&mut replies).cast(), receive) };
        assert_eq!(code, OK);
        let [reply] = replies.as_slice() else { panic!("元数据应仅回调一次") };
        let info = decode_plugin_metadata(reply).unwrap();
        assert_eq!(info, decode_plugin_metadata(&FEATHRISE_PLUGIN_METADATA).unwrap());
        validate_current_platform(&info).unwrap();
        assert_eq!(info.id, "example.counter");
        assert!(info.runtime.is_none() && info.runtime_dependencies.is_empty());
    }

    #[test]
    fn independent_sessions_keep_their_own_state() {
        let make = || CounterTool::create(SessionConfig {
            plugin_id: "example.counter".into(), project_id: "fixture".into(),
            project_root: String::new(), asset_root: String::new(),
        }).unwrap();
        let (mut first, mut second) = (make(), make());
        // 计数回执正确之外，工具页还必须能从首个快照发起该动作。
        let page = first.request(Request::Open);
        page.validate("example.counter").unwrap();
        let increment = page.actions.iter().find(|a| a.id == "increment" && a.enabled).unwrap();
        first.request(Request::Action { document: 0, action: increment.id.clone(), value: String::new() });
        assert_eq!(first.request(Request::Open).revision, 1);
        assert_eq!(second.request(Request::Open).revision, 0);
    }
}

//! 真实工程注册表经有界邮箱、协议编码和解码后仍保留字段类型与默认值。
use super::*;
use crate::EditorComponentAppExt;
use feathrise_editor_protocol::{Limits, read_frame, write_frame};
use feathrise_scene_content::editor_components::{CATALOG_FORMAT, ComponentCatalog};

#[derive(Component, Reflect, Default)]
struct Example {
    count: u32,
}

#[test]
fn editor_component_catalog_is_negotiated_and_retries_a_full_mailbox_once() {
    let mut app = App::new();
    app.register_editor_component::<Example>();
    let catalog = app.world().resource::<ComponentCatalog>();
    let bytes = std::sync::Arc::new(serde_json::to_vec(catalog).unwrap());
    app.insert_resource(EmbeddedProjectState {
        mode: Mode::Editing,
        world_id: 45,
        revision: 0,
        transitioning: false,
    });
    for offered in [false, true] {
        let (mut runtime, _, output, _) = super::super::transport::test_runtime_with_writer(1);
        runtime.component_catalog = Some(bytes.clone());
        let capabilities = if offered {
            vec![CATALOG_FORMAT.to_string()]
        } else {
            vec![]
        };
        receive_control(
            app.world_mut(),
            &mut runtime,
            Message::Hello {
                build_identity: "test".into(),
                capabilities,
            },
        )
        .unwrap();
        publish_component_catalog(app.world(), &mut runtime).unwrap();
        assert!(output.try_recv().is_err());
        runtime.ready = true;
        runtime
            .transport
            .send(Message::Status {
                world_id: 45,
                mode: Mode::Editing,
                revision: 0,
                frame: 1,
                ticks: 0,
            })
            .unwrap();
        publish_component_catalog(app.world(), &mut runtime).unwrap();
        assert_eq!(runtime.component_catalog.is_some(), offered);
        output.try_recv().unwrap();
        publish_component_catalog(app.world(), &mut runtime).unwrap();
        if offered {
            let mut stream = Vec::new();
            write_frame(&mut stream, &output.try_recv().unwrap(), &Limits::default()).unwrap();
            let frame = read_frame(&mut stream.as_slice(), &Limits::default())
                .unwrap()
                .unwrap();
            assert!(matches!(frame.message, Message::Preview {
                sequence: 45, ref format, ref scene_id, ..
            } if format == CATALOG_FORMAT && *scene_id == frame.identity.project_id));
            let received: ComponentCatalog = serde_json::from_slice(&frame.payload.unwrap()).unwrap();
            assert_eq!(received.0[Example::type_path()].default["count"], 0);
        }
        publish_component_catalog(app.world(), &mut runtime).unwrap();
        assert!(output.try_recv().is_err());
    }
}

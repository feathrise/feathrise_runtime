//! 冻结内容与延迟编码只描述待写数据，实际生成、提交与回滚由事务执行端负责。

use std::io::Write; // 完整写入与sync确保字节stage可作为提交完成值。
use std::path::{Path, PathBuf}; // 目标、依赖和事务内部路径保持原生平台路径。
use std::sync::Arc; // 大型R8作者源沿用冻结草稿的共享所有权，避免保存时复制整图。

pub type BytesProducer<'a> = Box<dyn FnOnce() -> Result<PreparedBytes<'a>, String> + 'a>; // 编码只在对应stage即将写入时执行一次。
pub type StagedFileProducer<'a> = Box<dyn FnOnce(&Path, &Path) -> Result<(), String> + 'a>; // 外部工具只读取已完成依赖stage并直接生成当前stage。
pub type StreamProducer<'a> = Box<dyn FnOnce(&mut dyn Write) -> Result<(), String> + 'a>; // 场景角色JSON直接编码到stage，不生成第二份完整字节数组。

/// 保存项按需生成内存字节、流或依赖较早 stage 的完整外部文件。
pub enum PreparedProducer<'a> {
    Bytes(BytesProducer<'a>), // JSON、作者源与普通派生仍逐项生成并立即写盘释放。
    Stream(StreamProducer<'a>), // 任意规模JSON沿流式写入路径处理。
    FromStagedFile {
        source_target: PathBuf, // 依赖目标必须在同批当前项之前，正式路径尚未发布。
        produce: StagedFileProducer<'a>, // 闭包接收依赖stage与当前输出stage的精确路径。
    },
}

/// 一个已经冻结目标与输入、但尚未生成大型派生字节的保存项。
pub struct PreparedWrite<'a> {
    pub path: PathBuf,             // 已通过对应资产所有者规则校验的最终路径。
    produce: PreparedProducer<'a>, // 字节编码或受检stage依赖都只消费一次。
}

/// stage时短暂持有的三种字节所有权，写完当前项立即释放。
pub enum PreparedBytes<'a> {
    Borrowed(&'a [u8]),   // 保存任务独占的小型作者Vec可以直接借用。
    Owned(Vec<u8>),       // 当前JSON/KTX2/PNG/R16/GLB编码结果由本项短暂持有。
    Shared(Arc<Vec<u8>>), // 大型raw R8画布只复制Arc句柄。
}

impl PreparedBytes<'_> {
    /// 统一取得只读字节切片而不改变当前所有权。
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes, // 生命周期绑定冻结草稿直到保存任务结束。
            Self::Owned(bytes) => bytes.as_slice(), // 写完对应stage即释放，不与下一派生物叠加。
            Self::Shared(bytes) => bytes.as_slice(), // Arc保证其他后台任务释放也不影响保存。
        }
    }
}

impl<'a> PreparedWrite<'a> {
    /// 登记已经生成的小型或兼容派生字节。
    pub fn new(path: PathBuf, bytes: Vec<u8>) -> Self {
        Self {
            path, // 已经生成的小型或兼容派生目标。
            produce: PreparedProducer::Bytes(Box::new(move || {
                Ok(PreparedBytes::Owned(bytes)) // 所有权只转移一次。
            })),
        }
    }

    /// 登记由冻结草稿直接借用的作者字节。
    pub fn borrowed(path: PathBuf, bytes: &'a [u8]) -> Self {
        Self {
            path, // 已冻结作者源对应的正式目标。
            produce: PreparedProducer::Bytes(Box::new(move || {
                Ok(PreparedBytes::Borrowed(bytes)) // 不复制草稿自有Vec。
            })),
        }
    }

    /// 登记通过Arc共享的大型作者源字节。
    pub fn shared(path: PathBuf, bytes: Arc<Vec<u8>>) -> Self {
        Self {
            path, // 大型共享R8对应的正式目标。
            produce: PreparedProducer::Bytes(Box::new(move || {
                Ok(PreparedBytes::Shared(bytes)) // 不复制整张作者图。
            })),
        }
    }

    /// 登记在当前stage开始前才执行的单项字节编码器。
    pub fn deferred<F>(path: PathBuf, produce: F) -> Self
    where
        F: FnOnce() -> Result<Vec<u8>, String> + 'a,
    {
        Self {
            path, // 全部目标先收集，编码函数稍后只生成这一项。
            produce: PreparedProducer::Bytes(Box::new(move || {
                produce().map(PreparedBytes::Owned) // 编码失败只会清理stage。
            })),
        }
    }

    /// 当前项从同批较早目标的完整stage生成，正式文件仍要等全部stage成功后共同发布。
    pub fn from_staged_file<F>(
        path: PathBuf,          // 当前派生文件的最终正式路径。
        source_target: PathBuf, // 依赖项在同批中的正式目标身份。
        produce: F,             // 只执行一次的外部或流式文件生成器。
    ) -> Self
    where
        F: FnOnce(&Path, &Path) -> Result<(), String> + 'a,
    {
        Self {
            path, // 当前项仍参与目标去重、backup、原子替换与回滚。
            produce: PreparedProducer::FromStagedFile {
                source_target,              // 事务会解析为尚未发布的完整stage。
                produce: Box::new(produce), // 生成器不能访问正式依赖路径。
            },
        }
    }

    /// 返回可选stage依赖的正式目标身份，供事务在首个文件创建前验证拓扑顺序。
    #[doc(hidden)]
    pub fn source_target(&self) -> Option<&Path> {
        match &self.produce {
            PreparedProducer::Bytes(_) | PreparedProducer::Stream(_) => None, // 普通项没有跨stage依赖。
            PreparedProducer::FromStagedFile { source_target, .. } => Some(source_target), // 外部文件项必须引用较早目标。
        }
    }

    /// 仅由事务执行端在预检通过后按顺序消费，维持每项一次编码。
    #[doc(hidden)]
    pub fn into_producer(self) -> PreparedProducer<'a> {
        self.produce
    }

    /// 登记项目统一漂亮UTF-8 JSON编码项。
    pub fn json<T>(path: PathBuf, value: &'a T) -> Self
    where
        T: serde::Serialize + ?Sized,
    {
        let error_path = path.clone(); // 延迟序列化仍需报告正式目标而不是内部stage。
        Self::streaming(path, move |writer| {
            serde_json::to_writer_pretty(&mut *writer, value)
                .map_err(|error| format!("序列化{}失败：{error}", error_path.display()))?;
            writer.write_all(b"\n").map_err(|error| error.to_string())
        }) // 输出与原漂亮JSON字节一致，但不保留完整编码副本。
    }

    /// 修改已有作者文件时沿用同一暂存队列，逐份合并扩展数据，后续失败仍由整批事务回滚。
    pub fn edited_json<T: serde::Serialize + serde::de::DeserializeOwned>(path: PathBuf, value: &'a T) -> Self {
        Self::deferred(path.clone(), move || crate::authoring_io::edit_json_file(&path, value))
    }

    /// 直接向本事务独占stage流式编码；闭包只能写候选，不能发布正式文件。
    pub fn streaming<F>(path: PathBuf, produce: F) -> Self
    where
        F: FnOnce(&mut dyn Write) -> Result<(), String> + 'a,
    {
        Self {
            path,
            produce: PreparedProducer::Stream(Box::new(produce)),
        }
    }
}

/// 以项目既有格式生成漂亮UTF-8 JSON并保留终止换行。
pub fn encode_json_bytes<T: serde::Serialize + ?Sized>(
    path: &Path, // 只用于报告正式目标身份。
    value: &T,   // 冻结草稿中的可序列化值。
) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| format!("序列化{}失败：{error}", path.display()))?; // 非有限值等错误发生在正式发布前。
    bytes.push(b'\n'); // 与既有atomic_write_json输出保持字节兼容。
    Ok(bytes) // 当前项stage写完后立即释放。
}

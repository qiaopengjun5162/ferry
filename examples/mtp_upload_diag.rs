//! 真表上传分步诊断：绕开 ferry 封装，直接看 mtp-rs 每一步的状态。
//!
//! 关键看 `upload` 失败时 `partial` 是 None 还是 Some：
//! - None  = 卡在 SendObjectInfo（对象还没在设备上建出来）
//! - Some  = 卡在 SendObject 数据阶段（对象已建，但数据没发完/没收到回执）
//!
//! 用法：cargo run --example mtp_upload_diag -- /tmp/ferry-sz-8.mp3

use bytes::Bytes;
use futures::stream;
use mtp_rs::mtp::{MtpDevice, NewObjectInfo};
use std::path::PathBuf;

fn main() {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("用法：mtp_upload_diag <测试音频>");
    let name = path.file_name().unwrap().to_str().unwrap().to_string();
    let size = std::fs::metadata(&path).unwrap().len();
    let data = std::fs::read(&path).unwrap();

    pollster::block_on(async move {
        println!("1. 枚举设备");
        let devices = MtpDevice::list_devices().expect("枚举失败");
        for d in &devices {
            println!(
                "   VID={:04x} PID={:04x} serial={:?}",
                d.vendor_id, d.product_id, d.serial_number
            );
        }
        let pick = devices
            .iter()
            .find(|d| d.vendor_id == 0x091e && d.product_id == 0x50a1)
            .expect("没找到 Garmin Forerunner 265 (091e:50a1)");
        let serial = pick.serial_number.clone().expect("手表要有序列号");
        println!("   -> 选中 serial={serial:?}");

        println!("2. 打开会话");
        let device = MtpDevice::open_by_serial(&serial).await.expect("打开失败");
        println!("   capabilities: {:?}", device.capabilities());

        println!("3. 列存储");
        let storages = device.storages().await.expect("列存储失败");
        let storage = &storages[0];
        println!(
            "   storage {:?}: {:?}",
            storage.id(),
            storage.info().description
        );

        println!("4. 找 Music 文件夹");
        let roots = storage.list_objects(None).await.expect("列根目录失败");
        let music = roots
            .iter()
            .find(|o| o.is_folder() && o.filename.eq_ignore_ascii_case("Music"))
            .expect("没找到 Music 文件夹");
        println!("   Music handle={:?}", music.handle);

        println!("5. 上传 {name} ({size} 字节)");
        let chunks = vec![Ok::<_, std::io::Error>(Bytes::from(data))];
        let result = storage
            .upload_with_progress(
                Some(music.handle),
                NewObjectInfo::file(name.clone(), size),
                stream::iter(chunks),
                |_| std::ops::ControlFlow::Continue(()),
            )
            .await;

        match result {
            Ok(handle) => {
                println!("   OK handle={handle:?}");
                println!("6. 清理测试文件");
                let _ = storage.delete(handle).await;
            }
            Err(e) => {
                println!("   失败 source={:?}", e.source);
                println!("   partial={:?}", e.partial.map(|h| h.0));
                if let Some(partial) = e.partial {
                    println!("7. 删除 partial 对象");
                    match storage.delete(partial).await {
                        Ok(()) => println!("   删掉了"),
                        Err(why) => println!("   删不掉：{why:?}"),
                    }
                }
            }
        }
    });
}

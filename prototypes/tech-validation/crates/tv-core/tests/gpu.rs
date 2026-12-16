//! 没有适配器的机器上，这里的测试打印说明后跳过；CPU 测试在各模块里，始终会跑。
use std::sync::{Mutex, MutexGuard, PoisonError};
use tv_core::*;

const P: Params = Params {
    exposure: 0.6,
    contrast: 0.3,
    saturation: 0.4,
};

/// 同一进程里的 D3D12 设备是共用的，一个测试移除设备会波及其他测试，所以 GPU 测试排队执行。
static GPU: Mutex<()> = Mutex::new(());

/// 没有适配器时返回 None。有适配器却初始化失败算测试失败，不算跳过。
fn lock_gpu() -> Option<MutexGuard<'static, ()>> {
    let guard = GPU.lock().unwrap_or_else(PoisonError::into_inner);
    if GpuRenderer::adapters().is_empty() {
        eprintln!("跳过：没有适配器");
        return None;
    }
    Some(guard)
}

fn cpu_render(image: &LinearImage, p: &Params, edge: u32) -> Rgba8Image {
    let mut cpu = CpuRenderer::default();
    cpu.set_source(image).unwrap();
    cpu.render(p, edge).unwrap()
}

#[track_caller]
fn assert_same(a: &Rgba8Image, b: &Rgba8Image) -> Diff {
    let d = compare(a, b).expect("尺寸不同");
    assert!(d.max <= 1, "{}x{}：{d:?}", a.width, a.height);
    d
}

fn check_all(image: &LinearImage, params: &[Params], edges: &[u32]) {
    let mut gpu = GpuRenderer::new(AdapterChoice::Any).unwrap();
    let mut cpu = CpuRenderer::default();
    cpu.set_source(image).unwrap();
    gpu.set_source(image).unwrap();
    let mut total = Diff::default();
    for p in params {
        for &edge in edges {
            let d = compare(&cpu.render(p, edge).unwrap(), &gpu.render(p, edge).unwrap())
                .expect("尺寸不同");
            assert!(
                d.max <= 1,
                "{}x{} 长边 {edge} {p:?}：{d:?}",
                image.width,
                image.height
            );
            total.merge(d);
        }
    }
    println!("{} {}x{}：{total:?}", gpu.name(), image.width, image.height);
}

#[test]
fn 各种尺寸和参数下与_cpu_一致() {
    let Some(_lock) = lock_gpu() else { return };
    for (w, h) in [
        (1, 1),
        (2, 1),
        (1, 7),
        (33, 17),
        (601, 403),
        (40000, 3),
        (3, 5000),
    ] {
        check_all(
            &synthetic_image(w, h, 7),
            &check_params(),
            &[0, 1, 64, 333, 1280, 9999],
        );
    }
}

#[test]
fn 极端像素值与_cpu_一致() {
    let Some(_lock) = lock_gpu() else { return };
    check_all(&extreme_image(701, 502), &check_params(), &[100, 450, 9999]);
    check_all(
        &LinearImage {
            width: 64,
            height: 48,
            data: vec![0.0; 64 * 48 * 4],
        },
        &check_params(),
        &[10, 64],
    );
}

/// 2400 万像素超过单个缓冲 128 MB 的上限，会分成 3 段。
#[test]
fn 大图分段处理与_cpu_一致() {
    let Some(_lock) = lock_gpu() else { return };
    check_all(
        &synthetic_image(6000, 4000, 7),
        &[P, Params::default()],
        &[1280, 2560, 6000],
    );
}

#[test]
fn 换原图后不用旧的缩小版本() {
    let Some(_lock) = lock_gpu() else { return };
    let (a, b) = (synthetic_image(400, 300, 1), extreme_image(400, 300));
    let mut gpu = GpuRenderer::new(AdapterChoice::Any).unwrap();
    for image in [&a, &b, &a] {
        gpu.set_source(image).unwrap();
        assert_same(&cpu_render(image, &P, 200), &gpu.render(&P, 200).unwrap());
    }
}

#[test]
fn 设备丢失后能重建并继续出图() {
    let Some(_lock) = lock_gpu() else { return };
    let image = synthetic_image(900, 600, 5);
    let expected = cpu_render(&image, &P, 500);
    let faults: &[Fault] = if cfg!(windows) {
        &[Fault::DestroyDevice, Fault::RemoveDevice]
    } else {
        &[Fault::DestroyDevice]
    };
    for &fault in faults {
        let mut r = AutoRenderer::new(AdapterChoice::Any);
        r.set_source(&image).unwrap();
        assert_same(&expected, &r.render(&P, 500).unwrap());
        for _ in 0..3 {
            // 渲染之间丢失
            r.gpu()
                .expect("应当还在用 GPU")
                .fault_injector()
                .inject(fault)
                .unwrap();
            assert_same(&expected, &r.render(&P, 500).unwrap());
            // 换原图之前丢失
            r.gpu()
                .expect("应当重建了 GPU")
                .fault_injector()
                .inject(fault)
                .unwrap();
            r.set_source(&image).unwrap();
            assert_same(&expected, &r.render(&P, 500).unwrap());
        }
        assert!(
            r.gpu().is_some(),
            "{fault:?} 后没能重建 GPU：{:#?}",
            r.events()
        );
        assert_no_panic(&r);
        println!("{fault:?}：{:#?}", r.events());
    }
}

/// wgpu 内部 panic 会被 AutoRenderer 接住并记在 events 里，正常情况下不应出现。
fn assert_no_panic(r: &AutoRenderer) {
    assert!(
        !r.events().iter().any(|e| e.contains("内部崩溃")),
        "{:#?}",
        r.events()
    );
}

/// 渲染过程中从另一个线程制造故障，每次结果仍要正确。
#[test]
fn 渲染途中设备丢失() {
    let Some(_lock) = lock_gpu() else { return };
    let image = synthetic_image(1500, 1000, 5);
    let expected = cpu_render(&image, &P, 1500);
    let fault = if cfg!(windows) {
        Fault::RemoveDevice
    } else {
        Fault::DestroyDevice
    };
    let mut r = AutoRenderer::new(AdapterChoice::Any);
    r.set_source(&image).unwrap();
    for delay in 0..20 {
        if let Some(gpu) = r.gpu() {
            let injector = gpu.fault_injector();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                injector.inject(fault)
            });
        }
        for _ in 0..3 {
            assert_same(&expected, &r.render(&P, 1500).unwrap());
        }
        if r.gpu().is_none() {
            r.set_source(&image).unwrap();
        }
    }
    assert_no_panic(&r);
    println!("{:#?}", r.events());
}

#[test]
fn 显存不足不崩溃() {
    let Some(_lock) = lock_gpu() else { return };
    let image = synthetic_image(900, 600, 5);
    let expected = cpu_render(&image, &P, 500);

    // 申请 1 TB 缓冲失败后，同一个设备继续可用
    let mut gpu = GpuRenderer::new(AdapterChoice::Any).unwrap();
    gpu.set_source(&image).unwrap();
    gpu.fault_injector().inject(Fault::HugeBuffer).unwrap();
    assert_same(&expected, &gpu.render(&P, 500).unwrap());
    drop(gpu);

    // 预算为 0，任何申请都按显存不足处理
    if cfg!(windows) {
        assert!(GpuRenderer::with_memory_budget(AdapterChoice::Any, Some(0)).is_err());
        let mut r = AutoRenderer::with_memory_budget(AdapterChoice::Any, Some(0));
        r.set_source(&image).unwrap();
        assert_same(&expected, &r.render(&P, 500).unwrap());
        assert_eq!(r.name(), "cpu");
        println!("{:#?}", r.events());
    }
}

#[test]
fn 没有可用_gpu_时退回_cpu() {
    let _lock = GPU.lock();
    let mut r = AutoRenderer::new(AdapterChoice::Index(99));
    assert_eq!(r.name(), "cpu");
    assert!(r.render(&P, 100).is_err(), "没有原图应当报错");
    let image = synthetic_image(90, 60, 5);
    r.set_source(&image).unwrap();
    assert_eq!(
        compare(&cpu_render(&image, &P, 50), &r.render(&P, 50).unwrap())
            .unwrap()
            .max,
        0
    );
}

#[test]
fn 过宽的图由_cpu_处理() {
    let _lock = GPU.lock();
    let image = synthetic_image(70000, 2, 5);
    let mut r = AutoRenderer::new(AdapterChoice::Any);
    r.set_source(&image).unwrap();
    assert_eq!(r.render(&P, 1000).unwrap().width, 1000);
    assert_eq!(r.name(), "cpu");
}

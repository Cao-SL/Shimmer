//! 解码缓存（CORE-20261216-02，计划 2.4）：命中与不命中逐字节相同；照片变了、版本不符、文件坏了都不会用错；
//! 写不进去照样能用；按上限删最久没用的；清空；缓存里没有照片的名字和路径；原图不变。
//! 这里的测试大多不用解码子进程，照片源由程序生成（不要样张，CI 里跑）。

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use shimmer_core::source::{Pyramid, RawColor as CoreRawColor, SourceColor, SourceImage, SourceLayout};
use shimmer_decode::cache::{CacheError, DEFAULT_MAX_BYTES, Key, Stored};
use shimmer_decode::proto::{Options, RawColor};
use shimmer_decode::{CancelToken, DecodeCache, Failure, Format, Input, Meta, Want};

/// 本测试自己的临时目录，测试结束时删掉（只删这个目录）
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let n = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("shimmer-cache-test-{name}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 给缓存当"照片"的文件：内容随意（不解码），算键用
fn fake_photo(dir: &Path, name: &str, seed: u8) -> PathBuf {
    let path = dir.join(name);
    let data: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 ^ seed).collect();
    fs::write(&path, data).unwrap();
    path
}

/// RAW 一样的照片源：16 位 RGB 加色彩信息。色彩信息里有 -0.0、很小的数，核对逐位保存
fn raw_source(width: u32, height: u32, seed: u16) -> (SourceImage, Meta) {
    let words: Vec<u16> =
        (0..width as usize * height as usize * 3).map(|i| (i as u16).wrapping_mul(40503).wrapping_add(seed)).collect();
    let raw = RawColor {
        as_shot_mul: [2.123_456_7, 1.0, 1.534_567_8],
        cam_to_working: [[1.7, -0.5, -0.2], [-0.0, 1.3, -0.3], [0.05, -0.4, 1.35]],
        xyz_to_cam: Some([[0.9, 1e-30, -0.1], [-0.3, 1.1, 0.2], [0.01, -0.2, 0.75]]),
        monochrome: false,
    };
    let color = SourceColor::Raw(CoreRawColor {
        as_shot_mul: raw.as_shot_mul,
        cam_to_working: raw.cam_to_working,
        xyz_to_cam: raw.xyz_to_cam,
        monochrome: raw.monochrome,
    });
    let source = SourceImage::new(width, height, SourceLayout::Rgb16, color, Arc::new(words)).unwrap();
    let meta = Meta {
        format: Format::Raw,
        make: "Test".into(),
        model: "Model".into(),
        raw: Some(raw),
        orientation: 6,
        preview_similarity: Some(0.987_654_3),
        warnings: vec!["拍摄白平衡不可用".into()],
        ..Meta::default()
    };
    (source, meta)
}

fn pyramid(source: SourceImage) -> Pyramid {
    Pyramid::build(Arc::new(source)).unwrap()
}

/// 原图的修改时间：大多数测试不关心它
const T0: &str = "2026-12-01T00:00:00.000Z";

/// 照片的指纹怎么算由 shimmer-io 定，这里只要"内容不同就不同"：用整个文件的哈希代替
fn key_with(photo: &Path, options: &Options) -> Key {
    let data = fs::read(photo).unwrap();
    Key::new(data.len() as u64, &common::sha256_hex(&data), options)
}

fn key(photo: &Path) -> Key {
    key_with(photo, &Options::default())
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(list) = fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> =
        list.map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "sdc")).collect();
    v.sort();
    v
}

fn written(r: Result<Stored, CacheError>) -> u64 {
    match r {
        Ok(Stored::Written { bytes, .. }) => bytes,
        other => panic!("应该写进缓存：{other:?}"),
    }
}

fn assert_same(a: &Pyramid, b: &Pyramid) {
    let (sa, sb) = (&a.source, &b.source);
    assert_eq!((sa.width, sa.height, sa.layout), (sb.width, sb.height, sb.layout));
    assert!(sa.bytes() == sb.bytes(), "整图像素逐字节相同");
    assert_eq!(sa.color, sb.color);
    if let (SourceColor::Raw(x), SourceColor::Raw(y)) = (&sa.color, &sb.color) {
        let bits = |r: &CoreRawColor| {
            let mut v: Vec<u32> =
                r.as_shot_mul.iter().chain(r.cam_to_working.iter().flatten()).map(|f| f.to_bits()).collect();
            v.extend(r.xyz_to_cam.iter().flatten().flatten().map(|f| f.to_bits()));
            v
        };
        assert_eq!(bits(x), bits(y), "色彩信息逐位相同");
    }
    assert_eq!(a.levels.len(), b.levels.len());
    for (x, y) in a.levels.iter().zip(&b.levels) {
        assert_eq!((x.width, x.height), (y.width, y.height));
        let (bx, by): (&[u8], &[u8]) = (bytemuck::cast_slice(&x.data), bytemuck::cast_slice(&y.data));
        assert!(bx == by, "缩小图逐字节相同");
    }
}

fn meta_json(m: &Meta) -> String {
    serde_json::to_string(m).unwrap()
}

#[test]
fn 命中与写入的内容逐字节相同() {
    let t = TempDir::new("same");
    let photo = fake_photo(&t.0, "a.arw", 1);
    let cache = DecodeCache::new(t.0.join("cache"));
    let (source, meta) = raw_source(2700, 300, 7);
    let p = pyramid(source);
    assert_eq!(p.levels.len(), 3);
    let k = key(&photo);
    assert!(cache.load(&k, None).unwrap().is_none(), "还没写");
    written(cache.store(&k, T0, photo.parent(), &meta, &p));
    let hit = cache.load(&k, None).unwrap().expect("应该命中");
    assert_same(&hit.pyramid, &p);
    assert_eq!(meta_json(&hit.meta), meta_json(&meta));
    assert_eq!(hit.bytes, fs::metadata(&entries(&t.0.join("cache"))[0]).unwrap().len());
    // 命中之后的照片源也是内核能直接用的：缩小图能取
    let (plane, _) = hit.pyramid.view(shimmer_core::source::Region::FULL, 320, 36).unwrap();
    assert_eq!((plane.width, plane.height), (320, 36));

    // 已成像的图（浮点 RGBA、没有缩小图的小图）也一样；默认四种格式都收，只收 RAW 时不写
    let png = fake_photo(&t.0, "b.png", 2);
    let floats: Vec<f32> = (0..200 * 100 * 4).map(|i| (i % 977) as f32 / 900.0 - 0.01).collect();
    let small = pyramid(SourceImage::from_rgba_f32(200, 100, floats).unwrap());
    let png_meta = Meta { format: Format::Png, profile_source: "assumed_srgb".into(), ..Meta::default() };
    let raw_only = DecodeCache::with_limits(t.0.join("cache"), DEFAULT_MAX_BYTES, &[Format::Raw]);
    let copy = Arc::new(pyramid(small.source.as_ref().clone()));
    assert!(raw_only.prepare(key(&png), T0.into(), None, &png_meta, copy).is_none());
    assert_eq!(raw_only.store(&key(&png), T0, png.parent(), &png_meta, &small), Ok(Stored::Skipped("format")));
    written(
        cache
            .prepare(key(&png), T0.into(), png.parent().map(Path::to_path_buf), &png_meta, Arc::new(small))
            .unwrap()
            .write(),
    );
    let hit = cache.load(&key(&png), None).unwrap().unwrap();
    assert!(hit.pyramid.levels.is_empty() && !hit.pyramid.source.is_raw());
    assert_eq!(meta_json(&hit.meta), meta_json(&png_meta));
}

/// 键只看指纹和解码选项：内容变了不命中；只是挪了位置、改了名字照样命中（`IO-20261216-01`）。
/// 原图够得着、修改时间变了不命中（可能只改了中间，指纹看不出来）；够不着时不比
#[test]
fn 照片改过不命中_挪了位置照样命中_够不着时不比修改时间() {
    let t = TempDir::new("changed");
    let photo = fake_photo(&t.0, "a.nef", 3);
    let cache = DecodeCache::new(t.0.join("cache"));
    let (source, meta) = raw_source(800, 600, 1);
    let p = pyramid(source);
    let k = key(&photo);
    written(cache.store(&k, T0, photo.parent(), &meta, &p));
    assert!(cache.load(&key(&photo), None).unwrap().is_some());

    let moved = t.0.join("别处").join("b.nef");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&photo, &moved).unwrap();
    assert!(cache.load(&key(&moved), Some(T0)).unwrap().is_some(), "挪了位置照样命中");
    let later = "2026-12-01T00:00:00.001Z";
    assert!(cache.load(&key(&moved), Some(later)).unwrap().is_none(), "原图改过");
    let hit = cache.load(&key(&moved), None).unwrap().expect("原图够不着：照旧给，条目没有因为上一次不符而删掉");
    assert_eq!(hit.modified, T0);
    // 原图不在了也查得到：键里只有指纹
    fs::remove_file(&moved).unwrap();
    assert!(cache.load(&k, None).unwrap().is_some());

    // 大小、快速哈希、解码选项有一样不同就不命中
    let o = Options::default();
    let base = Key::new(100, "aa", &o);
    assert_eq!(base, Key::new(100, "aa", &o));
    assert_ne!(base, Key::new(101, "aa", &o));
    assert_ne!(base, Key::new(100, "ab", &o));
    assert_ne!(base, Key::new(100, "aa", &Options { quality: 2, ..o }));
    assert!(cache.load(&base, None).unwrap().is_none());
}

/// 原图改过、重新解码之后换掉旧的条目，哪怕旧的那张还开着（映射着）
#[test]
fn 旧的条目正开着也换得掉() {
    let t = TempDir::new("replace");
    let photo = fake_photo(&t.0, "a.nef", 3);
    let cache = DecodeCache::new(t.0.join("cache"));
    let k = key(&photo);
    let (old, new) = (raw_source(800, 600, 1), raw_source(800, 600, 2));
    let (old, meta, new) = (pyramid(old.0), old.1, pyramid(new.0));
    written(cache.store(&k, T0, photo.parent(), &meta, &old));
    let open = cache.load(&k, Some(T0)).unwrap().unwrap();
    let later = "2026-12-02T00:00:00.000Z";
    written(cache.store(&k, later, photo.parent(), &meta, &new));
    assert_same(&open.pyramid, &old);
    assert!(cache.load(&k, Some(T0)).unwrap().is_none());
    assert_same(&cache.load(&k, Some(later)).unwrap().unwrap().pyramid, &new);
    drop(open);
    assert_eq!(cache.clear().removed, 1);
}

/// 读进内存之后、解码期间照片被改写：解出来的、存进缓存的都是读到的那一份，键也按那一份的字节算
#[test]
fn 解码期间文件被改_键按实际读到的字节算() {
    let t = TempDir::new("midway");
    let photo = t.0.join("a.png");
    let png = |seed: u8| {
        let pixels: Vec<u8> = common::pattern_rgb8(400, 300).iter().map(|v| v.wrapping_add(seed)).collect();
        common::png(common::PngSpec::rgb8(400, 300, &pixels))
    };
    let (old, new) = (png(0), png(90));
    fs::write(&photo, &old).unwrap();
    let data = fs::read(&photo).unwrap();
    let input = Input::filled(data.len() as u64, |b| {
        b.copy_from_slice(&data);
        Ok::<(), Failure>(())
    })
    .unwrap();
    let mut d = common::decoder();
    let decoded = std::thread::scope(|s| {
        let decoding = s.spawn(|| d.decode_input(&input, "png", Want::Image, &CancelToken::new()).unwrap());
        fs::write(&photo, &new).unwrap();
        decoding.join().unwrap()
    });
    let key_of = |b: &[u8]| Key::new(b.len() as u64, &common::sha256_hex(b), &Options::default());
    let cache = DecodeCache::new(t.0.join("cache"));
    let p = pyramid(decoded.to_source().unwrap());
    written(cache.store(&key_of(input.bytes()), T0, photo.parent(), &decoded.meta, &p));

    assert!(cache.load(&key_of(&new), None).unwrap().is_none(), "没有存在新内容的名下");
    let hit = cache.load(&key_of(&old), None).unwrap().expect("存在读到的那一份的名下");
    let direct = d.decode_bytes(&old, "png", Want::Image, &CancelToken::new()).unwrap();
    assert_same(&hit.pyramid, &pyramid(direct.to_source().unwrap()));
}

/// 改文件头里的字段并重算文件头的校验和，模拟"另一个版本写的、自身完好的缓存文件"
fn rewrite_header(path: &Path, offset: usize, bytes: &[u8]) {
    let mut b = fs::read(path).unwrap();
    let header_len = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
    b[offset..offset + bytes.len()].copy_from_slice(bytes);
    let sum = Sha256::digest(&b[..header_len]);
    b[header_len..header_len + 32].copy_from_slice(&sum);
    fs::write(path, b).unwrap();
}

#[test]
fn 版本不符就删掉重建() {
    let t = TempDir::new("version");
    let photo = fake_photo(&t.0, "a.cr3", 4);
    let dir = t.0.join("cache");
    let cache = DecodeCache::new(dir.clone());
    let (source, meta) = raw_source(640, 480, 2);
    let p = pyramid(source);
    let k = key(&photo);
    for (offset, bytes, code) in
        [(16, vec![0xAB; 32], "version"), (8, 99u32.to_le_bytes().to_vec(), "version"), (48, vec![0; 32], "wrongKey")]
    {
        written(cache.store(&k, T0, photo.parent(), &meta, &p));
        let entry = entries(&dir).pop().unwrap();
        rewrite_header(&entry, offset, &bytes);
        let e = cache.load(&k, None).err().expect("版本不符不能用");
        assert_eq!(e.code, code);
        assert!(entries(&dir).is_empty(), "不能用的条目当场删掉");
        assert!(cache.load(&k, None).unwrap().is_none());
        written(cache.store(&k, T0, photo.parent(), &meta, &p));
        assert_same(&cache.load(&k, None).unwrap().unwrap().pyramid, &p);
        cache.clear();
    }
    // 版本指纹由格式、解码算法、缩小图算法等算出，进程内不变
    assert_eq!(shimmer_decode::cache::version(), shimmer_decode::cache::version());
}

#[test]
fn 坏的缓存文件改为直接解码然后重建() {
    let t = TempDir::new("corrupt");
    let photo = fake_photo(&t.0, "a.dng", 5);
    let dir = t.0.join("cache");
    let cache = DecodeCache::new(dir.clone());
    let (source, meta) = raw_source(2700, 200, 3);
    let p = pyramid(source);
    let k = key(&photo);
    written(cache.store(&k, T0, photo.parent(), &meta, &p));
    let entry = entries(&dir).pop().unwrap();
    let good = fs::read(&entry).unwrap();
    let header_len = u32::from_le_bytes(good[12..16].try_into().unwrap()) as usize;
    let level_at =
        |i: usize| u64::from_le_bytes(good[212 + i * 24 + 8..212 + i * 24 + 16].try_into().unwrap()) as usize;
    let (first_level, last_level) = (level_at(0), level_at(2));

    type Damage = Box<dyn Fn(&mut Vec<u8>)>;
    let cases: Vec<(&str, Damage)> = vec![
        ("截掉末尾", Box::new(|b| b.truncate(b.len() - 1))),
        ("只剩一半", Box::new(|b| b.truncate(b.len() / 2))),
        ("只剩文件头的一部分", Box::new(|b| b.truncate(100))),
        ("零长度", Box::new(|b| b.clear())),
        ("魔数不对", Box::new(|b| b[0] ^= 0xff)),
        ("文件头里的尺寸被改", Box::new(|b| b[96] ^= 1)),
        ("解码说明被改", Box::new(move |b| b[header_len - 3] ^= 0x20)),
        ("文件头的校验和被改", Box::new(move |b| b[header_len + 5] ^= 1)),
        ("缩小图数据被改", Box::new(move |b| b[first_level + 1000] ^= 0x10)),
        ("最小一级缩小图被改", Box::new(move |b| b[last_level + 17] ^= 0x01)),
        ("末尾多了字节", Box::new(|b| b.extend_from_slice(&[0; 7]))),
    ];
    for (what, damage) in cases {
        let mut b = good.clone();
        damage(&mut b);
        fs::write(&entry, &b).unwrap();
        let e = cache.load(&k, None).err().unwrap_or_else(|| panic!("{what}：坏文件不能当作命中"));
        assert!(!e.code.is_empty(), "{what}");
        assert!(entries(&dir).is_empty(), "{what}：坏条目当场删掉");
        // 之后照常写一份新的、能命中
        written(cache.store(&k, T0, photo.parent(), &meta, &p));
        assert_same(&cache.load(&k, None).unwrap().unwrap().pyramid, &p);
    }
}

#[test]
fn 缓存目录写不进去不报错() {
    let t = TempDir::new("unwritable");
    let photo = fake_photo(&t.0, "a.orf", 6);
    // 缓存目录的路径其实是一个普通文件
    let not_dir = t.0.join("not-a-dir");
    fs::write(&not_dir, b"x").unwrap();
    let cache = DecodeCache::new(not_dir.clone());
    let (source, meta) = raw_source(300, 200, 4);
    let p = pyramid(source);
    let k = key(&photo);
    assert!(matches!(cache.load(&k, None), Ok(None) | Err(_)));
    let e = cache.store(&k, T0, photo.parent(), &meta, &p).expect_err("写不进去应返回错误");
    assert!(!e.code.is_empty());
    assert_eq!(cache.clear(), Default::default());
    assert_eq!(cache.usage(), 0);
    assert_eq!(fs::read(&not_dir).unwrap(), b"x", "那个文件不能被动");

    // 缓存目录就是照片所在目录：不写（原图只读，不往照片旁边写东西）
    let beside = DecodeCache::new(t.0.clone());
    assert_eq!(beside.store(&k, T0, photo.parent(), &meta, &p), Ok(Stored::Skipped("photoDir")));
    assert!(entries(&t.0).is_empty());
}

#[test]
fn 超过上限删最久没用的() {
    let t = TempDir::new("lru");
    let dir = t.0.join("cache");
    let (source, meta) = raw_source(1000, 700, 5);
    let p = pyramid(source);
    let photos: Vec<PathBuf> = (0..4).map(|i| fake_photo(&t.0, &format!("p{i}.raf"), 10 + i)).collect();
    let probe = DecodeCache::new(dir.clone());
    let size = written(probe.store(&key(&photos[0]), T0, None, &meta, &p));
    probe.clear();

    // 上限放得下三条
    let cache = DecodeCache::with_limits(dir.clone(), size * 3 + size / 2, &[Format::Raw]);
    let path_of = |i: usize| dir.join(format!("{}.sdc", key(&photos[i]).hex()));
    let base = SystemTime::now() - Duration::from_secs(1000);
    for (i, photo) in photos.iter().enumerate().take(3) {
        written(cache.store(&key(photo), T0, None, &meta, &p));
        let f = fs::File::options().write(true).open(path_of(i)).unwrap();
        f.set_modified(base + Duration::from_secs(i as u64 * 100)).unwrap();
    }
    // 用一次第 0 条：它变成最近用过的
    assert!(cache.load(&key(&photos[0]), None).unwrap().is_some());
    // 第四条写进去，超过上限：删掉最久没用的第 1 条
    match cache.store(&key(&photos[3]), T0, None, &meta, &p) {
        Ok(Stored::Written { evicted, .. }) => assert_eq!((evicted.removed, evicted.busy), (1, 0)),
        other => panic!("{other:?}"),
    }
    assert!(path_of(0).exists() && !path_of(1).exists() && path_of(2).exists() && path_of(3).exists());
    assert!(cache.usage() <= cache.max_bytes());

    // 单张超过上限的不缓存
    let tiny = DecodeCache::with_limits(t.0.join("tiny"), size - 1, &[Format::Raw]);
    assert_eq!(tiny.store(&key(&photos[0]), T0, None, &meta, &p), Ok(Stored::Skipped("tooLarge")));
    assert!(entries(&t.0.join("tiny")).is_empty());
}

#[test]
fn 清空缓存_只删自己的文件_删掉废弃的临时文件() {
    let t = TempDir::new("clear");
    let dir = t.0.join("cache");
    let cache = DecodeCache::new(dir.clone());
    let (source, meta) = raw_source(500, 400, 6);
    let p = pyramid(source);
    for i in 0..3 {
        let photo = fake_photo(&t.0, &format!("c{i}.pef"), 20 + i);
        written(cache.store(&key(&photo), T0, None, &meta, &p));
    }
    assert!(cache.usage() > 0);
    let other = dir.join("别的文件.txt");
    fs::write(&other, b"keep").unwrap();
    // 写了一半的临时文件：一天以前的（进程号是自己的也删），和别的、还活着的进程正在写的（不删）
    let hash = "ab".repeat(32);
    let stale = dir.join(format!("{hash}.{}.0.sdctmp", std::process::id()));
    fs::write(&stale, b"half").unwrap();
    fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(2 * 24 * 3600))
        .unwrap();
    let live = dir.join(format!("{hash}.{}.1.sdctmp", std::process::id()));
    fs::write(&live, b"writing").unwrap();

    let r = cache.clear();
    assert_eq!((r.removed, r.busy, r.stale_temp), (3, 0, 1));
    assert!(entries(&dir).is_empty() && cache.usage() == 0);
    assert!(other.exists() && live.exists() && !stale.exists());
}

/// 升级后旧格式的条目再也查不到，启动时清掉；现在的、更新的程序写的、认不出的都不动
#[test]
fn 旧格式的条目清掉_别的不动() {
    let t = TempDir::new("outdated");
    let dir = t.0.join("cache");
    let cache = DecodeCache::new(dir.clone());
    assert_eq!(cache.remove_outdated(), 0, "还没有缓存目录");
    let (source, meta) = raw_source(300, 200, 6);
    let p = pyramid(source);
    let path_of = |k: &Key| dir.join(format!("{}.sdc", k.hex()));
    let keys: Vec<Key> = (0..5).map(|i| Key::new(i, "aa", &Options::default())).collect();
    keys.iter().for_each(|k| _ = written(cache.store(k, T0, None, &meta, &p)));
    for (k, format) in [(&keys[0], 1u32), (&keys[1], 2), (&keys[2], 99)] {
        rewrite_header(&path_of(k), 8, &format.to_le_bytes());
    }
    // 名字像、内容不是的，和太短的
    fs::write(path_of(&keys[3]), b"NOTOURS\x01\x01\0\0\0 other").unwrap();
    let short = dir.join(format!("{}.sdc", "ab".repeat(32)));
    fs::write(&short, b"SHM").unwrap();
    let other = dir.join("旧的.txt");
    fs::write(&other, b"SHMDCAC\x01\x01\0\0\0").unwrap();
    assert_eq!(cache.remove_outdated(), 2);
    let there: Vec<bool> = keys.iter().map(|k| path_of(k).exists()).collect();
    assert_eq!(there, [false, false, true, true, true]);
    assert!(short.exists() && other.exists());
    assert!(cache.load(&keys[4], None).unwrap().is_some());
}

#[test]
fn 正在使用的条目删不掉也不报错() {
    let t = TempDir::new("busy");
    let photo = fake_photo(&t.0, "a.rw2", 7);
    let dir = t.0.join("cache");
    let cache = DecodeCache::with_limits(dir.clone(), DEFAULT_MAX_BYTES, &[Format::Raw]);
    let (source, meta) = raw_source(1200, 800, 8);
    let p = pyramid(source);
    let k = key(&photo);
    written(cache.store(&k, T0, photo.parent(), &meta, &p));
    let hit = cache.load(&k, None).unwrap().unwrap();
    // 整图像素映射着：Windows 上删不掉（跳过），其他系统可以删（映射照样能读）
    let r = cache.clear();
    assert_eq!(r.removed + r.busy, 1);
    let remaining = entries(&dir).len() as u32;
    assert_eq!(remaining, r.busy);
    // 按上限删（上限 0）也一样：删不掉的跳过
    let r = DecodeCache::with_limits(dir.clone(), 0, &[Format::Raw]).evict();
    assert_eq!(r.removed + r.busy, remaining);
    eprintln!("映射着的条目：清空时删掉 {}，跳过 {}", 1 - remaining, remaining);
    assert_same(&hit.pyramid, &p);
    drop(hit);
    cache.clear();
    assert!(entries(&dir).is_empty(), "不再使用之后能删掉");
}

#[test]
fn 两个写入同时进行也不会写坏() {
    let t = TempDir::new("race");
    let photo = fake_photo(&t.0, "a.srw", 9);
    let cache = DecodeCache::new(t.0.join("cache"));
    let (source, meta) = raw_source(900, 600, 9);
    let p = Arc::new(pyramid(source));
    let k = key(&photo);
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (cache, k, photo, meta, p) = (cache.clone(), k.clone(), photo.clone(), meta.clone(), p.clone());
            std::thread::spawn(move || cache.store(&k, T0, photo.parent(), &meta, &p))
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|h| h.join().unwrap()).collect();
    // 至少一个写成；其余的可能因为目标正被改名而失败，失败只是返回错误
    assert!(results.iter().any(|r| matches!(r, Ok(Stored::Written { .. }))), "{results:?}");
    assert_same(&cache.load(&k, None).unwrap().unwrap().pyramid, &p);
    let leftovers: Vec<_> = fs::read_dir(t.0.join("cache")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers.len(), 1, "不留临时文件：{leftovers:?}");
}

/// 缓存的文件名、目录和内容里都没有照片的文件名和路径；原图前后不变
#[test]
fn 缓存里没有照片的名字和路径_原图不变() {
    let t = TempDir::new("privacy");
    let private_dir = t.0.join("私人目录-folder");
    fs::create_dir_all(&private_dir).unwrap();
    let photo = fake_photo(&private_dir, "家人合影-private-name.arw", 11);
    let stamp =
        |p: &Path| (Sha256::digest(fs::read(p).unwrap()).to_vec(), fs::metadata(p).unwrap().modified().unwrap());
    let before = stamp(&photo);

    let dir = t.0.join("cache");
    let cache = DecodeCache::new(dir.clone());
    let (source, meta) = raw_source(2600, 100, 10);
    let p = pyramid(source);
    let k = key(&photo);
    assert!(!format!("{k:?}").contains("private"), "键的调试输出里也没有路径");
    written(cache.store(&k, T0, photo.parent(), &meta, &p));
    assert!(cache.load(&k, None).unwrap().is_some());
    assert_eq!(stamp(&photo), before, "原图只读：内容和修改时间不变");

    let full = fs::canonicalize(&photo).unwrap();
    let needles: Vec<Vec<u8>> = [
        "private-name".to_string(),
        "家人合影".to_string(),
        "私人目录".to_string(),
        full.to_string_lossy().into_owned(),
        photo.to_string_lossy().into_owned(),
    ]
    .iter()
    .flat_map(|s| [s.as_bytes().to_vec(), s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()])
    .collect();
    for entry in fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.contains("private") && !name.contains("家人"), "{name}");
        let bytes = fs::read(entry.path()).unwrap();
        for needle in &needles {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle.as_slice()), "缓存内容里出现了照片的名字或路径");
        }
    }
}

/// 错误只有代码，没有路径
#[test]
fn 缓存的错误不含路径() {
    let t = TempDir::new("errors");
    let not_dir = t.0.join("不是目录-secret");
    fs::write(&not_dir, b"x").unwrap();
    let (source, meta) = raw_source(300, 200, 4);
    let k = Key::new(1, "aa", &Options::default());
    let e = DecodeCache::new(not_dir).store(&k, T0, None, &meta, &pyramid(source)).err().unwrap();
    let text = format!("{e} {e:?}");
    assert!(!text.contains("secret") && !text.contains("不是目录"), "{text}");
}

/// 测量：3000×2000 的 JPEG 在子进程已启动时的解码时间（决定 JPEG 进不进缓存，计划执行记录里引用）。
/// 程序生成的图，编码器接近无损（数据比相机 JPEG 多，偏慢一侧）。
/// `cargo test -p shimmer-decode --release --test cache -- --ignored --nocapture 测量`
#[test]
#[ignore = "测量"]
fn 测量_3000x2000_的_jpeg_解码时间() {
    let (w, h) = (3000u32, 2000u32);
    let mut rng = common::Rng(20261220);
    let mut pixels = common::pattern_rgb8(w, h);
    for v in pixels.iter_mut() {
        *v = v.wrapping_add((rng.next() % 9) as u8);
    }
    let generated = common::jpeg::encode(w, h, 3, &pixels, &[]);
    let mut files = vec![("程序生成".to_string(), generated)];
    // 另外量一张给定的 JPEG（如相机直出的样张）：SHIMMER_MEASURE_JPEG 指向它
    if let Some(path) = std::env::var_os("SHIMMER_MEASURE_JPEG") {
        files.push(("指定文件".to_string(), fs::read(path).unwrap()));
    }
    let mut d = common::decoder();
    d.ensure_started().unwrap();
    for (what, data) in files {
        let mut times = Vec::new();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let img = d.decode_bytes(&data, "jpg", Want::Image, &CancelToken::new()).unwrap();
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            let t = &img.meta.timings;
            eprintln!(
                "{what} {}x{}：子进程内 解码 {:.0}，转色彩空间 {:.0} 毫秒",
                img.width, img.height, t.open_ms, t.convert_ms
            );
            let source = img.to_source().unwrap();
            let start = std::time::Instant::now();
            let p = Pyramid::build(Arc::new(source)).unwrap();
            eprintln!("缩小图 {:.0} 毫秒（{} 级）", start.elapsed().as_secs_f64() * 1000.0, p.levels.len());
        }
        eprintln!("{what} JPEG（{} KB）解码，子进程已启动：{times:.0?} 毫秒", data.len() / 1024);
    }
}

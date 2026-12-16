//! 时间的文字形式：RFC 3339（UTC，到毫秒），如 `2026-12-16T08:00:00.123Z`。
//!
//! 项目描述里的建立时间、照片指纹里的修改时间都用它（契约"工程文件"）。不引入日期库：只需要
//! "从 Unix 时间换算成公历"这一个方向，用 Howard Hinnant 的 civil_from_days 算法。
use std::time::{SystemTime, UNIX_EPOCH};

/// 把时间写成 RFC 3339（UTC，毫秒）。早于 1970 年的时间按 1970 年写（文件时间被调乱时不至于出错）。
pub fn rfc3339(t: SystemTime) -> String {
    let ms = t.duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    rfc3339_ms(ms as i64)
}

/// 现在的时间。
pub fn now_rfc3339() -> String {
    rfc3339(SystemTime::now())
}

/// Unix 毫秒 → RFC 3339。
pub fn rfc3339_ms(ms: i64) -> String {
    let ms = ms.max(0);
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z", sod / 3600, sod / 60 % 60, sod % 60)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 换算() {
        assert_eq!(rfc3339_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
        // 2026-12-16T08:00:00.123Z
        assert_eq!(rfc3339_ms(1_797_408_000_123), "2026-12-16T08:00:00.123Z");
        assert_eq!(rfc3339_ms(-5), "1970-01-01T00:00:00.000Z");
    }
}

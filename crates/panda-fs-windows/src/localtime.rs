//! Datas para exibição: o catálogo guarda UTC; a tela mostra a hora local
//! (com o horário de verão vigente **naquela** data, pelas regras do
//! Windows).

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    TzSpecificLocalTimeToSystemTime,
};

fn to_filetime(ft: u64) -> FILETIME {
    FILETIME {
        dwLowDateTime: (ft & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ft >> 32) as u32,
    }
}

fn from_filetime(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn zero_systemtime() -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    }
}

fn systemtime_of(ft: u64) -> Option<SYSTEMTIME> {
    let f = to_filetime(ft);
    let mut st = zero_systemtime();
    // SAFETY: ponteiros para estruturas locais válidas.
    #[allow(unsafe_code)]
    let ok = unsafe { FileTimeToSystemTime(&raw const f, &raw mut st) };
    (ok != 0).then_some(st)
}

fn filetime_of(st: &SYSTEMTIME) -> Option<u64> {
    let mut f = to_filetime(0);
    // SAFETY: ponteiros para estruturas locais válidas.
    #[allow(unsafe_code)]
    let ok = unsafe { SystemTimeToFileTime(st, &raw mut f) };
    (ok != 0).then(|| from_filetime(f))
}

fn format(st: &SYSTEMTIME) -> String {
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}",
        st.wDay, st.wMonth, st.wYear, st.wHour, st.wMinute, st.wSecond
    )
}

/// FILETIME (UTC) → "dd/mm/aaaa hh:mm:ss" na hora local.
pub fn filetime_local_text(ft: u64) -> Option<String> {
    let utc = systemtime_of(ft)?;
    let mut local = zero_systemtime();
    // SAFETY: fuso nulo = o fuso atual do Windows; ponteiros válidos.
    #[allow(unsafe_code)]
    let ok = unsafe {
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const utc, &raw mut local)
    };
    (ok != 0).then(|| format(&local))
}

/// "AAAA-MM-DDThh:mm:ss[.ffffff]Z" (formato do catálogo) → FILETIME.
pub fn utc_text_to_filetime(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || !s.ends_with('Z')
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<u16>().ok();
    let st = SYSTEMTIME {
        wYear: num(0..4)?,
        wMonth: num(5..7)?,
        wDayOfWeek: 0,
        wDay: num(8..10)?,
        wHour: num(11..13)?,
        wMinute: num(14..16)?,
        wSecond: num(17..19)?,
        wMilliseconds: 0,
    };
    let base = filetime_of(&st)?;
    // Fração de segundo (até 7 dígitos = 100 ns).
    let frac = s.get(19..s.len() - 1).unwrap_or("");
    let extra = match frac.strip_prefix('.') {
        Some(d) if !d.is_empty() && d.len() <= 9 && d.bytes().all(|c| c.is_ascii_digit()) => {
            let mut digits: String = d.chars().take(7).collect();
            while digits.len() < 7 {
                digits.push('0');
            }
            digits.parse::<u64>().ok()?
        }
        Some(_) => return None,
        None if frac.is_empty() => 0,
        None => return None,
    };
    base.checked_add(extra)
}

/// Data/hora UTC do catálogo → texto na hora local (ou o próprio texto, se
/// não puder ser convertido).
pub fn utc_text_local(s: &str) -> String {
    utc_text_to_filetime(s)
        .and_then(filetime_local_text)
        .unwrap_or_else(|| s.to_owned())
}

/// Dia local (meia-noite, ou o último instante do dia com `end_of_day`)
/// → texto UTC no formato do catálogo. Aceita "AAAA-MM-DD".
pub fn local_day_to_utc_text(day: &str, end_of_day: bool) -> Option<String> {
    let b = day.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| day.get(r)?.parse::<u16>().ok();
    let local = SYSTEMTIME {
        wYear: num(0..4)?,
        wMonth: num(5..7)?,
        wDayOfWeek: 0,
        wDay: num(8..10)?,
        wHour: if end_of_day { 23 } else { 0 },
        wMinute: if end_of_day { 59 } else { 0 },
        wSecond: if end_of_day { 59 } else { 0 },
        wMilliseconds: if end_of_day { 999 } else { 0 },
    };
    // Recusa datas inexistentes (ex.: 31/02).
    filetime_of(&local)?;
    let mut utc = zero_systemtime();
    // SAFETY: fuso nulo = o fuso atual; ponteiros válidos.
    #[allow(unsafe_code)]
    let ok = unsafe {
        TzSpecificLocalTimeToSystemTime(std::ptr::null(), &raw const local, &raw mut utc)
    };
    if ok == 0 {
        return None;
    }
    let micros = if end_of_day { 999_999 } else { 0 };
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{micros:06}Z",
        utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn utc_text_roundtrips_through_filetime() {
        // 2026-12-04T23:22:08.397921Z
        let ft = utc_text_to_filetime("2026-12-04T23:22:08.397921Z").unwrap();
        let st = systemtime_of(ft).unwrap();
        assert_eq!(
            (
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
            ),
            (2026, 12, 4, 23, 22, 8)
        );
        assert_eq!(ft % 10_000_000, 3_979_210);
        assert_eq!(
            utc_text_to_filetime("2026-12-04T23:22:08Z").unwrap(),
            ft - 3_979_210
        );
        for bad in [
            "",
            "2026-12-04",
            "2026-13-04T00:00:00Z",
            "2026-12-04T00:00:00",
            "2026-12-04T00:00:00.x1Z",
        ] {
            assert_eq!(utc_text_to_filetime(bad), None, "{bad}");
        }
    }

    #[test]
    fn local_text_and_day_bounds_are_consistent() {
        let start = local_day_to_utc_text("2026-12-04", false).unwrap();
        let end = local_day_to_utc_text("2026-12-04", true).unwrap();
        assert!(start < end);
        // Meia-noite local, mostrada de volta na hora local.
        assert_eq!(utc_text_local(&start), "04/12/2026 00:00:00");
        assert_eq!(utc_text_local(&end), "04/12/2026 23:59:59");
        assert_eq!(local_day_to_utc_text("2026-02-31", false), None);
        assert_eq!(local_day_to_utc_text("04/12/2026", false), None);
        assert_eq!(utc_text_local("não é data"), "não é data");
    }
}

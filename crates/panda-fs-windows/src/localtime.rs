//! Datas para exibição: o catálogo guarda UTC; a tela mostra a hora local
//! (com o horário de verão vigente **naquela** data, pelas regras do
//! Windows para aquele ano — fuso dinâmico: um backup de 2018 no Brasil
//! usa o horário de verão de 2018, que deixou de existir em 2019).

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, GetDynamicTimeZoneInformation,
    SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTimeEx,
};

/// Fuso atual do Windows, com as regras de cada ano.
fn current_zone() -> Option<DYNAMIC_TIME_ZONE_INFORMATION> {
    let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: ponteiro para uma estrutura local válida.
    #[allow(unsafe_code)]
    let r = unsafe { GetDynamicTimeZoneInformation(&raw mut z) };
    // TIME_ZONE_ID_INVALID
    (r != u32::MAX).then_some(z)
}

/// UTC → hora local, pelas regras do ano daquela data.
fn utc_to_local(utc: &SYSTEMTIME) -> Option<SYSTEMTIME> {
    let z = current_zone()?;
    let mut local = zero_systemtime();
    // SAFETY: ponteiros para estruturas locais válidas.
    #[allow(unsafe_code)]
    let ok = unsafe { SystemTimeToTzSpecificLocalTimeEx(&raw const z, utc, &raw mut local) };
    (ok != 0).then_some(local)
}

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
    utc_to_local(&utc).map(|local| format(&local))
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

/// Data/hora UTC do catálogo → dia do calendário local `(ano, mês, dia)`,
/// com o fuso e o horário de verão vigentes naquela data.
pub fn utc_text_local_date(s: &str) -> Option<(u16, u16, u16)> {
    let utc = systemtime_of(utc_text_to_filetime(s)?)?;
    utc_to_local(&utc).map(|local| (local.wYear, local.wMonth, local.wDay))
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
    let zone = current_zone()?;
    let mut utc = zero_systemtime();
    // SAFETY: ponteiros para estruturas locais válidas.
    #[allow(unsafe_code)]
    let ok = unsafe {
        TzSpecificLocalTimeToSystemTimeEx(&raw const zone, &raw const local, &raw mut utc)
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

/// Data e hora locais "AAAA-MM-DD HH:MM" ou "AAAA-MM-DD HH:MM:SS" (com
/// espaço ou `T`) → texto UTC no formato do catálogo, com o fuso e o
/// horário de verão vigentes naquela data.
pub fn local_datetime_to_utc_text(text: &str) -> Option<String> {
    let text = text.trim();
    let (day, clock) = text.split_once([' ', 'T'])?;
    let b = day.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let num = |s: &str| s.parse::<u16>().ok();
    let local = SYSTEMTIME {
        wYear: num(&day[0..4])?,
        wMonth: num(&day[5..7])?,
        wDayOfWeek: 0,
        wDay: num(&day[8..10])?,
        wHour: num(parts[0]).filter(|h| *h < 24)?,
        wMinute: num(parts[1]).filter(|m| *m < 60)?,
        wSecond: match parts.get(2) {
            Some(s) => num(s).filter(|s| *s < 60)?,
            None => 0,
        },
        wMilliseconds: 0,
    };
    filetime_of(&local)?;
    let zone = current_zone()?;
    let mut utc = zero_systemtime();
    // SAFETY: ponteiros para estruturas locais válidas.
    #[allow(unsafe_code)]
    let ok = unsafe {
        TzSpecificLocalTimeToSystemTimeEx(&raw const zone, &raw const local, &raw mut utc)
    };
    if ok == 0 {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000000Z",
        utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn local_date_and_time_go_to_utc_and_back() {
        let utc = local_datetime_to_utc_text("2026-12-07 15:50").unwrap();
        assert!(
            utc_text_local(&utc).starts_with("07/12/2026 15:50")
                || utc_text_local(&utc).contains("15:50"),
            "{utc}"
        );
        assert_eq!(
            local_datetime_to_utc_text("2026-12-07T15:50:30").map(|u| u[17..19].to_owned()),
            Some("30".into())
        );
        for bad in [
            "2026-12-07",
            "2026-02-31 10:00",
            "2026-12-07 24:00",
            "ontem 10:00",
            "2026-12-07 10:0",
        ] {
            assert_eq!(local_datetime_to_utc_text(bad), None, "{bad}");
        }
    }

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

    #[test]
    fn local_date_follows_the_local_day_boundaries() {
        // Primeiro e último instantes de um dia local caem nesse dia, qualquer
        // que seja o fuso da máquina.
        let start = local_day_to_utc_text("2026-03-08", false).unwrap();
        let end = local_day_to_utc_text("2026-03-08", true).unwrap();
        assert_eq!(utc_text_local_date(&start), Some((2026, 3, 8)));
        assert_eq!(utc_text_local_date(&end), Some((2026, 3, 8)));
        assert_eq!(utc_text_local_date("não é data"), None);
    }

    #[test]
    fn past_daylight_saving_rules_are_used_for_old_dates() {
        // Só no fuso de Brasília: em 2018 havia horário de verão (UTC-2 em
        // dezembro); desde 2019 não há (UTC-3). Em outro fuso, nada a
        // conferir aqui.
        let Some(z) = current_zone() else { return };
        let key = String::from_utf16_lossy(&z.TimeZoneKeyName);
        if key.trim_end_matches('\0') != "E. South America Standard Time" {
            return;
        }
        assert_eq!(
            utc_text_local("2018-12-01T12:00:00.000000Z"),
            "01/12/2018 10:00:00"
        );
        assert_eq!(
            utc_text_local("2026-12-01T12:00:00.000000Z"),
            "01/12/2026 09:00:00"
        );
    }
}

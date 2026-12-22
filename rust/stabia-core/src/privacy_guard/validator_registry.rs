// ------------------------------------------------------------------------------
// Stabia — Privacy Guard: Validator Registry
// Copyright © 2026 Francesco Paolo Passaro
// Licensed under the MIT License. See LICENSE file in the project root.
//
// Algorithmic validators for 30+ PII formats (IBAN, credit-card LUHN, Italian CF/PIVA,
// Polish PESEL, French NIR, Chinese ID, Russian INN, German SteuerID, etc.).
// Mirrors Caveman.PrivacyGuard.ValidatorRegistry.
// ------------------------------------------------------------------------------

use std::collections::HashMap;
use std::sync::RwLock;
use once_cell::sync::Lazy;

/// Core validation helpers — public so other modules can call them directly.

/// Internal modulus-97 helper for IBAN validation.
fn mod97(digits: &[u8]) -> i32 {
    let mut rem = 0i32;
    for &d in digits {
        rem = ((rem * 10) + i32::from(d - b'0')) % 97;
    }
    rem
}

pub mod V {
    use super::mod97;

    /// Remove whitespace/dot/hyphen separators.
    pub fn clean_seps(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '.' && *c != '-')
            .collect()
    }

    // ════════════════════════════════════════════════════════════════
    // IBAN checksum  (ISO 13616)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_iban(raw: &str) -> bool {
        let c = clean_seps(raw).to_uppercase();
        if c.len() < 4 || c.len() > 34 {
            return false;
        }
        if !c[..2].chars().all(|c| c.is_ascii_alphabetic())
            || !c[2..4].chars().all(|c| c.is_ascii_digit())
        {
            return false;
        }

        // Move first-4 chars to end → "ABCDDD…BBAA"
        let rearranged: String = format!("{}{}", &c[4..], &c[..4]);

        // Letters → numbers (A=10 … Z=35)
        let num_str: String = rearranged
            .chars()
            .map(|ch| match ch {
                '0'..='9' => ch.to_string(),
                'A'..='Z' => format!("{}", (ch as u8 - b'A') as i32 + 10),
                _ => unreachable!(),
            })
            .collect();

        mod97(num_str.as_bytes()) == 1
    }

    // ════════════════════════════════════════════════════════════════
    // Luhn  (credit cards, national IDs, etc.)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_luhn(raw: &str) -> bool {
        let d: Vec<u32> = raw
            .chars()
            .filter(|c| c.is_ascii_digit())
            .map(|c| (c as u8 - b'0') as u32)
            .collect();
        if d.len() < 13 || d.len() > 19 {
            return false;
        }
        let mut sum = 0u32;
        let mut alt = false;
        for n in d.iter().rev() {
            let val = if alt {
                let doubled = n * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                *n
            };
            sum += val;
            alt = !alt;
        }
        sum % 10 == 0
    }

    // ════════════════════════════════════════════════════════════════
    // Italian Fiscal Code (Codice Fiscale – 16 chars)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_cf_it(cf: &str) -> bool {
        if cf.len() != 16 {
            return false;
        }
        let cf = cf.to_uppercase();
        const ODD_D: [i32; 10] = [1, 0, 5, 7, 9, 13, 15, 17, 19, 21];
        const ODD_L: [i32; 26] = [
            1, 0, 5, 7, 9, 13, 15, 17, 19, 21, 2, 4, 18, 20, 11, 3, 6, 8, 12, 14, 16, 10, 22, 25, 24, 23,
        ];
        let mut sum = 0i32;
        for i in 0u32..15 {
            let ch = cf.chars().nth(i as usize).unwrap_or(' ');
            let odd_pos = i % 2 == 0;
            if ch.is_ascii_digit() {
                let digit = (ch as u8 - b'0') as i32;
                sum += if odd_pos { ODD_D[digit as usize] } else { digit };
            } else {
                let idx = (ch as u8 - b'A') as usize;
                if idx >= 26 {
                    return false;
                }
                sum += if odd_pos { ODD_L[idx] } else { idx as i32 };
            }
        }
        let expected_check = (b'A' + (sum % 26) as u8) as char;
        cf.chars().nth(15) == Some(expected_check)
    }

    // ════════════════════════════════════════════════════════════════
    // Italian VAT Number (Partita IVA – 11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_piva_it(piva: &str) -> bool {
        let c = piva.replace("IT", "");
        if c.len() != 11 || !c.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [1, 2, 1, 2, 1, 2, 1, 2, 1, 2];
        let digits: Vec<i32> = c.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let mut sum = 0i32;
        for i in 0..10 {
            let v = digits[i] * w[i];
            sum += if v > 9 { v - 9 } else { v };
        }
        (10 - sum % 10) % 10 == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // French Social Security (NIR – 15 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_nir_fr(nir: &str) -> bool {
        let clean = nir.replace(" ", "");
        if clean.len() != 15 || !clean.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let first13: u64 = match clean[..13].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        let check: u64 = match clean[13..].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        (97 - (first13 % 97)) == check
    }

    // ════════════════════════════════════════════════════════════════
    // Spanish NIF/NIE (9 chars: 8 digits + letter)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_nif_es(nif: &str) -> bool {
        let clean = nif.to_uppercase().replace(" ", "");
        if clean.len() != 9 {
            return false;
        }
        let n: u32 = match clean[..8].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        const CHARS: &[u8] = b"TRWAGMYFPDXBNJZSQVHLCKE";
        CHARS[n as usize] == clean.as_bytes()[8]
    }

    // ════════════════════════════════════════════════════════════════
    // Polish PESEL (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_pesel_pl(pesel: &str) -> bool {
        if pesel.len() != 11 || !pesel.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [1, 3, 7, 9, 1, 3, 7, 9, 1, 3, 1];
        let digits: Vec<i32> = pesel.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        sum % 10 == 0
    }

    // ════════════════════════════════════════════════════════════════
    // Dutch BSN (9 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_bsn_nl(bsn: &str) -> bool {
        if bsn.len() != 9 || !bsn.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [9, 8, 7, 6, 5, 4, 3, 2, -1];
        let digits: Vec<i32> = bsn.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        sum % 11 == 0
    }

    // ════════════════════════════════════════════════════════════════
    // Swedish Personal ID (Personnummer – 10 or 12 digits + separator)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_personnummer_se(raw: &str) -> bool {
        let all_digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        let core = if all_digits.len() == 12 {
            &all_digits[2..]
        } else {
            &all_digits
        };
        if core.len() != 10 || !core.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let digits: Vec<i32> = core.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let mut sum = 0i32;
        for i in 0u32..9 {
            let n = digits[i as usize] * if i % 2 == 0 { 2 } else { 1 };
            sum += if n > 9 { n - 9 } else { n };
        }
        (10 - sum % 10) % 10 == digits[9]
    }

    // ════════════════════════════════════════════════════════════════
    // Finnish HETU (11 chars: DDMMYY separator AAA ABC)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_hetu_fi(s: &str) -> bool {
        if s.len() != 11 {
            return false;
        }
        let sep = s.chars().nth(6).unwrap_or(' ');
        if !"+-ABCDEF".contains(sep) {
            return false;
        }
        let num_part: String = s[..6].chars().chain(s[7..10].chars()).collect();
        let n: u32 = match num_part.parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        const CHECK: &[u8] = b"0123456789ABCDEFHJKLMNPRSTUVWXY";
        CHECK[(n % 31) as usize] == s.as_bytes()[10]
    }

    // ════════════════════════════════════════════════════════════════
    // Danish CPR (10 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_cpr_dk(s: &str) -> bool {
        let clean: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean.len() != 10 {
            return false;
        }
        let w = [4, 3, 2, 7, 6, 5, 4, 3, 2, 1];
        let digits: Vec<i32> = clean.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        sum % 11 == 0
    }

    // ════════════════════════════════════════════════════════════════
    // Portuguese NIF (9 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_nif_pt(s: &str) -> bool {
        if s.len() != 9 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [9, 8, 7, 6, 5, 4, 3, 2];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let ctrl = if 11 - sum % 11 >= 10 { 0 } else { 11 - sum % 11 };
        ctrl == digits[8]
    }

    // ════════════════════════════════════════════════════════════════
    // Irish PPSN (8 or 9 chars: 7 digits + 1 letter [+ W])
    // ════════════════════════════════════════════════════════════════

    pub fn validate_ppsn_ie(raw: &str) -> bool {
        let clean = raw.replace(" ", "").to_uppercase();
        let len = clean.len();
        if len != 8 && len != 9 {
            return false;
        }
        if !clean[..7].chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [8, 7, 6, 5, 4, 3, 2];
        let digits: Vec<i32> = clean[..7].chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVW";
        let expected = LETTERS[(sum % 23) as usize] as char;
        if clean.chars().nth(7) != Some(expected) {
            return false;
        }
        len == 9 && clean.chars().nth(8) == Some('W')
    }

    // ════════════════════════════════════════════════════════════════
    // Greek AFM / Tax Number (9 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_afm_gr(s: &str) -> bool {
        if s.len() != 9 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [256, 128, 64, 32, 16, 8, 4, 2];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let result = (sum % 11) % 10;
        result == digits[8]
    }

    // ════════════════════════════════════════════════════════════════
    // Czech RC (birth number – 9 or 10 digits, optional /)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_rc_cz(s: &str) -> bool {
        let clean = s.replace("/", "");
        let len = clean.len();
        if len != 9 && len != 10 {
            return false;
        }
        if !clean.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if len == 10 {
            let first9: u64 = match clean[..9].parse() {
                Ok(v) => v,
                Err(_) => return false,
            };
            let check = (first9 % 11) as i32;
            if check == 10 {
                return false;
            }
            check == clean.chars().nth(9).unwrap() as i32 - '0' as i32
        } else {
            true
        }
    }

    // ════════════════════════════════════════════════════════════════
    // Romanian CNP (13 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_cnp_ro(s: &str) -> bool {
        if s.len() != 13 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [2, 7, 9, 1, 4, 6, 3, 5, 8, 2, 7, 9];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let ctrl = if sum % 11 == 10 { 1 } else { sum % 11 };
        ctrl == digits[12] as i32
    }

    // ════════════════════════════════════════════════════════════════
    // Bulgarian EGN (10 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_egn_bg(s: &str) -> bool {
        if s.len() != 10 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [2, 4, 8, 5, 10, 9, 7, 3, 6];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        (sum % 11) % 10 == digits[9] as i32
    }

    // ════════════════════════════════════════════════════════════════
    // Croatian OIB (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_oib_hr(s: &str) -> bool {
        if s.len() != 11 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = (0u32..10).map(|i| digits[i as usize] * (11 - i as i32)).sum();
        let ctrl = if 11 - sum % 11 == 10 { 0 } else { 11 - sum % 11 };
        ctrl == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // Slovenian EMSO (13 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_emso_si(s: &str) -> bool {
        if s.len() != 13 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [7, 6, 5, 4, 3, 2, 7, 6, 5, 4, 3, 2];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let ctrl = if 11 - sum % 11 >= 10 { 0 } else { 11 - sum % 11 };
        ctrl == digits[12]
    }

    // ════════════════════════════════════════════════════════════════
    // Lithuanian Personal Code (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_ak_lt(s: &str) -> bool {
        if s.len() != 11 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let w1 = [1, 2, 3, 4, 5, 6, 7, 8, 9, 1];
        let sum1: i32 = digits[..10].iter().zip(w1.iter()).map(|(d, w)| d * w).sum();
        let ctrl = sum1 % 11;
        if ctrl == 10 {
            let w2 = [3, 4, 5, 6, 7, 8, 9, 1, 2, 3];
            let sum2: i32 = digits[..10].iter().zip(w2.iter()).map(|(d, w)| d * w).sum();
            let ctrl2 = sum2 % 11;
            return if ctrl2 == 10 { digits[10] == 0 } else { ctrl2 == digits[10] };
        }
        ctrl == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // Latvian Personal Code (11 digits after removing non-digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_pk_lv(s: &str) -> bool {
        let clean: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean.len() != 11 {
            return false;
        }
        let w = [1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
        let digits: Vec<i32> = clean.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits[..10].iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let ctrl = if 11 - sum % 11 == 10 { 0 } else { 11 - sum % 11 };
        ctrl == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // Estonian IK (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_ik_ee(s: &str) -> bool {
        if s.len() != 11 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let w1 = [1, 2, 3, 4, 5, 6, 7, 8, 9, 1];
        let sum1: i32 = digits[..10].iter().zip(w1.iter()).map(|(d, w)| d * w).sum();
        let ctrl = sum1 % 11;
        if ctrl == 10 {
            let w2 = [3, 4, 5, 6, 7, 8, 9, 1, 2, 3];
            let sum2: i32 = digits[..10].iter().zip(w2.iter()).map(|(d, w)| d * w).sum();
            let ctrl2 = sum2 % 11;
            return if ctrl2 == 10 { digits[10] == 0 } else { ctrl2 == digits[10] };
        }
        ctrl == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // German Steuer-ID (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_steu_id_de(s: &str) -> bool {
        if s.len() != 11 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = (0u32..10).map(|i| digits[i as usize] * ((i + 1) as i32)).sum();
        let rem = sum % 11;
        let expected = if rem == 0 { 0 } else { 11 - rem };
        expected != 10 && expected == digits[10]
    }

    // ════════════════════════════════════════════════════════════════
    // Belgian National Registry (11 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_nn_be(s: &str) -> bool {
        if s.len() != 11 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let first9: u64 = match s[..9].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        let check: u64 = match s[9..].parse() {
            Ok(v) => v,
            Err(_) => return false,
        };
        (97 - (first9 % 97)) % 100 == check
    }

    // ════════════════════════════════════════════════════════════════
    // UK NINO (e.g. QQ 12 34 56 A)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_nino_gb(s: &str) -> bool {
        let clean = s.replace(" ", "").to_uppercase();
        if clean.len() != 9 {
            return false;
        }
        if !clean[..2].chars().all(|c| c.is_ascii_alphabetic())
            || !clean[2..8].chars().all(|c| c.is_ascii_digit())
            || !clean[8..9].chars().all(|c| c.is_ascii_alphabetic())
        {
            return false;
        }
        const FORBIDDEN_PREFIXES: [&str; 7] = ["BG", "GB", "NK", "KN", "TN", "NT", "ZZ"];
        let prefix = &clean[..2];
        if FORBIDDEN_PREFIXES.contains(&prefix) {
            return false;
        }
        const FORBIDDEN_FIRST: [char; 6] = ['D', 'F', 'I', 'Q', 'U', 'V'];
        const FORBIDDEN_SECOND: [char; 7] = ['D', 'F', 'I', 'O', 'Q', 'U', 'V'];
        let first = clean.chars().next().unwrap();
        let second = clean.chars().nth(1).unwrap();
        !(FORBIDDEN_FIRST.contains(&first) || FORBIDDEN_SECOND.contains(&second))
    }

    // ════════════════════════════════════════════════════════════════
    // Swiss AHV / SVG (13 digits starting with 756)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_ahv_ch(raw: &str) -> bool {
        let clean: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean.len() != 13 || !clean.starts_with("756") {
            return false;
        }
        let digits: Vec<i32> = clean.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let mut sum = 0i32;
        for i in 0u32..12 {
            let d = digits[i as usize];
            sum += if i % 2 == 0 { d } else { d * 3 };
        }
        let check = (10 - sum % 10) % 10;
        check == digits[12]
    }

    // ════════════════════════════════════════════════════════════════
    // Chinese ID Card 18-digit (last char can be X)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_id_cn(s: &str) -> bool {
        let clean = s.to_uppercase();
        if clean.len() != 18 || !clean[..17].chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let last = clean.chars().last().unwrap();
        if last != 'X' && !last.is_ascii_digit() {
            return false;
        }
        let w = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
        let digits: Vec<i32> = clean[..17].chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits.iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        const CHECK_CHARS: &[u8] = b"10X98765432";
        let expected = CHECK_CHARS[(sum % 11) as usize] as char;
        last == expected
    }

    // ════════════════════════════════════════════════════════════════
    // Russian INN 12-digit
    // ════════════════════════════════════════════════════════════════

    pub fn validate_inn_ru(s: &str) -> bool {
        if s.len() != 12 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w1 = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
        let w2 = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum1: i32 = digits[..10].iter().zip(w1.iter()).map(|(d, w)| d * w).sum();
        let c1 = (sum1 % 11) % 10;
        let sum2: i32 = digits[..11].iter().zip(w2.iter()).map(|(d, w)| d * w).sum();
        let c2 = (sum2 % 11) % 10;
        c1 == digits[10] && c2 == digits[11]
    }

    // ════════════════════════════════════════════════════════════════
    // German ID card / Ausweis (8 alphanum + 1 digit)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_idcard_de(s: &str) -> bool {
        let c = s.to_uppercase();
        if c.len() != 9 || !c.chars().last().unwrap().is_ascii_digit() {
            return false;
        }
        let w = [7, 3, 1, 7, 3, 1, 7, 3];
        let mut sum = 0i32;
        for i in 0..8 {
            let ch = c.chars().nth(i).unwrap_or(' ');
            match ch {
                '0'..='9' => {
                    sum += (ch as u8 - b'0') as i32 * w[i];
                }
                'A'..='Z' => {
                    sum += (ch as u8 - b'A' + 10) as i32 * w[i];
                }
                _ => return false,
            }
        }
        sum % 10 == (c.chars().last().unwrap() as u8 - b'0') as i32
    }

    // ════════════════════════════════════════════════════════════════
    // Ukrainian RNOKPP (10 digits)
    // ════════════════════════════════════════════════════════════════

    pub fn validate_rnokpp_ua(s: &str) -> bool {
        if s.len() != 10 || !s.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let w = [-1i32, 5, 7, 9, 4, 6, 10, 5, 7];
        let digits: Vec<i32> = s.chars().map(|c| (c as u8 - b'0') as i32).collect();
        let sum: i32 = digits[..9].iter().zip(w.iter()).map(|(d, w)| d * w).sum();
        let control = ((sum % 11) + 11) % 11 % 10;
        control == digits[9]
    }
}

// ────────────────────────────────────────────────────────────────────────
// ValidatorRegistry — singleton mapping name → closure.
// ────────────────────────────────────────────────────────────────────────

/// A shared validator, as returned by [`ValidatorRegistry::try_get`].
pub type ValidatorHandle = ValidatorFn;

type ValidatorFn = std::sync::Arc<dyn for<'a> Fn(&'a str) -> bool + Send + Sync>;

pub struct ValidatorRegistry {
    validators: RwLock<HashMap<String, ValidatorFn>>,
}

impl ValidatorRegistry {
    fn new() -> Self {
        let mut map = HashMap::new();
        restore_defaults(&mut map);
        Self {
            validators: RwLock::new(map),
        }
    }

    /// Global accessor.
    pub fn instance() -> &'static Self {
        static REGISTRY: Lazy<ValidatorRegistry> = Lazy::new(ValidatorRegistry::new);
        &REGISTRY
    }

    /// Register a custom validator by name (uppercased).
    pub fn register(name: &str, validator: impl Fn(&str) -> bool + Send + Sync + 'static) {
        Self::instance()
            .validators
            .write()
            .unwrap()
            .insert(name.to_uppercase(), std::sync::Arc::new(validator));
    }

    /// Unregister a validator by name. Returns true if present.
    pub fn unregister(name: &str) -> bool {
        Self::instance()
            .validators
            .write()
            .unwrap()
            .remove(name)
            .is_some()
    }

    /// Reset all entries back to defaults.
    pub fn reset() {
        let mut map = HashMap::new();
        restore_defaults(&mut map);
        let mut guard = Self::instance().validators.write().unwrap();
        guard.clear();
        *guard = map;
    }

    /// Look up a validator by name (case-insensitive via uppercasing).
    pub fn try_get(name: &str) -> Option<ValidatorHandle> {
        Self::instance()
            .validators
            .read()
            .unwrap()
            .get(name)
            .cloned()
    }

    /// Insert a validator internally (called during init / restore_defaults).
    fn add(name: &str, validator: ValidatorFn) {
        Self::instance()
            .validators
            .write()
            .unwrap()
            .insert(name.to_uppercase(), validator);
    }
}

fn restore_defaults(map: &mut HashMap<String, ValidatorFn>) {
    use crate::privacy_guard::validator_registry::V;
    macro_rules! add {
        ($name:expr, $func:ident) => {
            map.insert($name.to_uppercase(), std::sync::Arc::new(V::$func));
        };
    }

    // Europe
    add!("IBAN", validate_iban);
    add!("CF_IT", validate_cf_it);
    add!("PIVA_IT", validate_piva_it);
    add!("NIR_FR", validate_nir_fr);
    add!("NIF_ES", validate_nif_es);
    add!("PESEL_PL", validate_pesel_pl);
    add!("BSN_NL", validate_bsn_nl);
    add!("PERSONNUMMER_SE", validate_personnummer_se);
    add!("HETU_FI", validate_hetu_fi);
    add!("CPR_DK", validate_cpr_dk);
    add!("NIF_PT", validate_nif_pt);
    add!("PPSN_IE", validate_ppsn_ie);
    add!("AFM_GR", validate_afm_gr);
    add!("RC_CZ", validate_rc_cz);
    add!("CNP_RO", validate_cnp_ro);
    add!("EGN_BG", validate_egn_bg);
    add!("OIB_HR", validate_oib_hr);
    add!("EMSO_SI", validate_emso_si);
    add!("AK_LT", validate_ak_lt);
    add!("PK_LV", validate_pk_lv);
    add!("IK_EE", validate_ik_ee);
    add!("STEUER_ID_DE", validate_steu_id_de);
    add!("NN_BE", validate_nn_be);
    add!("NINO_GB", validate_nino_gb);
    add!("AHV_CH", validate_ahv_ch);

    // Non-Europe
    add!("LUHN", validate_luhn);           // universal (credit cards, etc.)
    add!("ID_CN", validate_id_cn);         // China
    add!("INN_RU", validate_inn_ru);       // Russia
    add!("IDCARD_DE", validate_idcard_de); // Germany (Ausweis)
    add!("RNOKPP_UA", validate_rnokpp_ua); // Ukraine
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_luhn_valid() {
        let v = ValidatorRegistry::try_get("LUHN").unwrap();
        assert!(v("4111111111111111"));
        assert!(v("5500000000000004"));
        assert!(v("340000000000009")); // Amex-style 15
    }

    #[test]
    fn test_validate_luhn_invalid() {
        let v = ValidatorRegistry::try_get("LUHN").unwrap();
        assert!(!v("4111111111111112"));
        assert!(!v("1234567890123456"));
    }

    #[test]
    fn test_validate_iban_valid() {
        let v = ValidatorRegistry::try_get("IBAN").unwrap();
        assert!(v("IT60X0542811101000000123456"));
        assert!(v("GB29NWBK60161331926819"));
        assert!(v("DE89370400440532013000"));
    }

    #[test]
    fn test_validate_iban_invalid() {
        let v = ValidatorRegistry::try_get("IBAN").unwrap();
        assert!(!v("IT000000000000000000"));
    }

    #[test]
    fn test_validate_cf_it_valid() {
        let v = ValidatorRegistry::try_get("CF_IT").unwrap();
        assert!(v("RSSMRA80A01H501U")); // Mario Rossi example
    }

    #[test]
    fn test_validate_cf_it_invalid() {
        let v = ValidatorRegistry::try_get("CF_IT").unwrap();
        assert!(!v("RSSMRA80A01H501X")); // wrong check character
    }

    #[test]
    fn test_validate_piva_it_valid() {
        let v = ValidatorRegistry::try_get("PIVA_IT").unwrap();
        assert!(v("01234567897"));
        assert!(!v("01234567891"));
    }

    #[test]
    fn test_validate_nino_gb_valid() {
        let v = ValidatorRegistry::try_get("NINO_GB").unwrap();
        assert!(v("AB123456A")); // valid format, no forbidden prefixes
    }

    #[test]
    fn test_validate_nino_gb_forbidden_prefix() {
        let v = ValidatorRegistry::try_get("NINO_GB").unwrap();
        assert!(!v("BG123456A")); // BG is forbidden
        assert!(!v("GB123456A")); // GB is forbidden
    }

    #[test]
    fn test_validate_ccf_it_invalid_length() {
        let v = ValidatorRegistry::try_get("CF_IT").unwrap();
        assert!(!v("RSSMRA80A01Z5"));   // too short
        assert!(!v("RSSMRA80A01Z50BC")); // too long
    }
}

use crate::Result;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub(super) fn profile_data(mut bytes: Vec<u8>, encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| "Слишком длинные аргументы")?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(
            "Не удалось обработать защищённые аргументы профиля текущего пользователя Windows"
                .into(),
        );
    }
    Ok(unsafe {
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        result
    })
}

fn sensitive_key(word: &str) -> bool {
    let key = word
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .to_ascii_lowercase()
        .replace('_', "-");
    [
        "token",
        "authorization",
        "password",
        "passwd",
        "secret",
        "api-key",
        "access-key",
        "credential",
        "cookie",
        "signature",
    ]
    .iter()
    .any(|needle| key == *needle || key.ends_with(&format!("-{needle}")))
}

pub fn redact(text: &str) -> String {
    use std::borrow::Cow;
    fn word(value: &str) -> Cow<'_, str> {
        if let Some((key, _)) = value.split_once('=').filter(|(key, _)| sensitive_key(key)) {
            return format!("{key}=[скрыто]").into();
        }
        let lowercase = value.to_ascii_lowercase();
        if lowercase.contains("hf_")
            || lowercase.contains("ghp_")
            || lowercase.contains("github_pat_")
            || lowercase.contains("gho_")
        {
            return "[скрыто]".into();
        }
        let Some(scheme) = lowercase.find("://") else {
            return value.into();
        };
        let start = scheme + 3;
        let end = value[start..]
            .find(['/', '?', '#'])
            .map_or(value.len(), |i| start + i);
        let authority = &value[start..end];
        let safe_authority = authority.rsplit('@').next().unwrap_or(authority);
        let tail = &value[end..];
        let path = tail.split(['?', '#']).next().unwrap_or("");
        if authority != safe_authority || tail != path {
            return format!(
                "{}{safe_authority}{path}{}",
                &value[..start],
                if tail != path {
                    "[параметры скрыты]"
                } else {
                    ""
                }
            )
            .into();
        }
        value.into()
    }
    let mut out = String::new();
    for (index, line) in text.split('\n').enumerate() {
        if index != 0 {
            out.push('\n');
        }
        let mut hide = false;
        let mut entire_tail = false;
        let mut start = 0;
        for token in line.split_inclusive(char::is_whitespace) {
            let value = token.trim_end_matches(char::is_whitespace);
            let end = value.len();
            if hide || entire_tail {
                if !value.is_empty() {
                    if !entire_tail || !hide {
                        out.push_str("[скрыто]");
                    }
                    hide = entire_tail;
                }
            } else {
                let key = value.trim_end_matches(':');
                entire_tail = value.ends_with(':') && sensitive_key(key);
                hide = entire_tail
                    || (value.starts_with("--") && sensitive_key(key))
                    || value.eq_ignore_ascii_case("bearer");
                out.push_str(&word(value));
            }
            out.push_str(&token[end..]);
            start += token.len();
        }
        debug_assert_eq!(start, line.len());
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn sensitive_output_is_redacted() {
        let input = "https://name:letmein@example.org/asset?token=a123#b456\nAuthorization: Bearer c789\n--api-key d567 --password=e456\nordinary line";
        let result = super::redact(input);
        for secret in ["letmein", "name:", "a123", "b456", "c789", "d567", "e456"] {
            assert!(!result.contains(secret), "{result}");
        }
        assert!(result.contains("example.org/asset"));
        assert!(result.ends_with("ordinary line"));
    }
}

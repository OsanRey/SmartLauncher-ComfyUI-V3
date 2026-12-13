use super::*;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub(super) fn dpapi(mut bytes: Vec<u8>, protect: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| "Слишком длинные учётные данные")?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        return Err(
            "Windows не удалось обработать токены этого профиля. Введите их в настройках".into(),
        );
    }
    // DPAPI owns the allocated buffer until LocalFree.
    let result = unsafe {
        let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        data
    };
    Ok(result)
}
impl Tokens {
    pub fn read(path: &Path) -> Result<Self> {
        let encrypted: Option<Vec<u8>> = load(path)?;
        match encrypted {
            None => Ok(Self::default()),
            Some(data) => serde_json::from_slice(&dpapi(data, false)?)
                .map_err(|_| "Недействительный файл токенов".into()),
        }
    }
    pub fn write(&self, path: &Path) -> Result<()> {
        let data = serde_json::to_vec(self).map_err(|_| "Не удалось сохранить токены")?;
        save(path, &dpapi(data, true)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_is_profile_local_and_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-tokens.json");
        let tokens = Tokens {
            civitai: "test-c".into(),
            huggingface: "test-h".into(),
        };
        tokens.write(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("test-"));
        let read = Tokens::read(&path).unwrap();
        assert_eq!(read.civitai, tokens.civitai);
        assert_eq!(read.huggingface, tokens.huggingface);
    }
}

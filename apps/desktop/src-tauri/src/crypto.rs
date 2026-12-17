// RDeX Personal — сквозное шифрование сессии.
//
// Ключ сессии выводится из пароля доступа (постоянный пароль или одноразовый
// PIN подтверждения) через HKDF-SHA256 со случайной солью, которую генерирует
// хост и рассылает зрителю. Каждое сообщение шифруется AES-256-GCM со
// случайным 96-битным nonce. Релей-сервер видит только шифротекст.
//
// Формат зашифрованного сообщения: [12 байт nonce][шифротекст][16 байт тега].

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::Rng;
use rand::RngCore;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const KEY_INFO: &[u8] = b"rdex-e2e-v1";
pub const PROOF_INFO: &[u8] = b"rdex-proof-v1";

pub struct SessionCrypto {
    cipher: Aes256Gcm,
}

/// Вывести 32-байтный ключ сессии из пароля и соли (base64-соль).
pub fn derive_key(password: &str, salt_b64: &str) -> [u8; 32] {
    let salt = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        salt_b64,
    )
    .unwrap_or_else(|_| salt_b64.as_bytes().to_vec());
    let hk = Hkdf::<Sha256>::new(Some(&salt), password.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(KEY_INFO, &mut key).expect("длина ключа корректна");
    key
}

/// Доказательство знания пароля: HMAC-SHA256(key, PROOF_INFO).
/// Сравнивается с постоянной задержкой.
pub fn proof(key: &[u8; 32]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("ключ 32 байта");
    mac.update(PROOF_INFO);
    let out = mac.finalize().into_bytes();
    hex(&out)
}

/// Постоянное сравнение двух строк-доказательств.
pub fn proof_matches(a: &str, b: &str) -> bool {
    let mut ok = a.len() == b.len();
    for (x, y) in a.bytes().zip(b.bytes()) {
        ok &= (x ^ y) == 0;
    }
    ok
}

impl SessionCrypto {
    pub fn new(key: [u8; 32]) -> Self {
        SessionCrypto {
            cipher: Aes256Gcm::new_from_slice(&key).expect("ключ 32 байта"),
        }
    }

    /// Зашифровать: [nonce 12][cipher+tag].
    pub fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ct = self
            .cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload { msg: plaintext, aad: b"rd" },
            )
            .expect("AES-GCM не падает при валидном nonce");
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    /// Расшифровать. Ошибка = неверный ключ / повреждённые данные.
    pub fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        if data.len() < 12 + 16 {
            return Err("слишком короткий кадр".into());
        }
        self.cipher
            .decrypt(
                Nonce::from_slice(&data[..12]),
                Payload {
                    msg: &data[12..],
                    aad: b"rd",
                },
            )
            .map_err(|_| "не удалось расшифровать: неверный пароль".into())
    }
}

pub fn new_salt() -> String {
    let mut s = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut s);
    base64::engine::general_purpose::STANDARD.encode(s)
}

pub fn generate_pin() -> String {
    // 6-значный PIN: gen_range без смещения распределения (в отличие от %).
    let n: u32 = rand::thread_rng().gen_range(0..1_000_000);
    format!("{:06}", n)
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let salt = new_salt();
        let key = derive_key("секрет123", &salt);
        let c = SessionCrypto::new(key);
        let data = b"hello world!".repeat(100);
        let enc = c.encrypt(&data);
        let dec = c.decrypt(&enc).unwrap();
        assert_eq!(dec, data);
    }

    #[test]
    fn wrong_password_fails() {
        let salt = new_salt();
        let c = SessionCrypto::new(derive_key("правильный", &salt));
        let enc = c.encrypt(b"secret data");
        let c2 = SessionCrypto::new(derive_key("неверный", &salt));
        assert!(c2.decrypt(&enc).is_err());
    }

    #[test]
    fn proof_equality() {
        let salt = new_salt();
        let k1 = derive_key("pin-123456", &salt);
        let k2 = derive_key("pin-123456", &salt);
        assert!(proof_matches(&proof(&k1), &proof(&k2)));
        let k3 = derive_key("pin-654321", &salt);
        assert!(!proof_matches(&proof(&k1), &proof(&k3)));
    }
}

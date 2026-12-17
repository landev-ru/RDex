// RDeX Personal — H.264-энкодер (OpenH264, программный, без внешних зависимостей).
//
// Выдаёт поток Annex-B. Из первого ключевого кадра извлекаются SPS/PPS,
// из них собирается avcC (description) для декодера WebCodecs в UI.

use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, UsageType,
};
use openh264::OpenH264API;

pub struct VideoEncoder {
    encoder: Encoder,
    pub width: usize,
    pub height: usize,
    pub fps: u32,
    pub bitrate_bps: u32,
    frame_no: u64,
}

impl VideoEncoder {
    pub fn new(width: usize, height: usize, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .bitrate(BitRate::from_bps(bitrate_bps))
            // Ключевой кадр раз в ~10 секунд + по запросу.
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps.clamp(1, 60) * 10))
            .num_threads(2);

        let encoder = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|e| format!("не удалось создать энкодер: {e}"))?;
        Ok(VideoEncoder {
            encoder,
            width,
            height,
            fps,
            bitrate_bps,
            frame_no: 0,
        })
    }

    /// Принудительно выдать ключевой кадр на следующем encode().
    pub fn force_keyframe(&mut self) {
        self.encoder.force_intra_frame();
    }

    /// Закодировать кадр. Возвращает (annexb-байты, ключевой_кадр).
    pub fn encode(&mut self, frame: &crate::capture::YuvFrame) -> Result<(Vec<u8>, bool), String> {
        let stream = self
            .encoder
            .encode(frame)
            .map_err(|e| format!("ошибка кодирования: {e}"))?;
        let keyframe = matches!(stream.frame_type(), FrameType::IDR);
        let data = stream.to_vec();
        self.frame_no += 1;
        if data.is_empty() {
            return Err("пустой кадр".into());
        }
        Ok((data, keyframe))
    }

    /// Номер кадра (для статистики).
    pub fn frames(&self) -> u64 {
        self.frame_no
    }
}

// ---------- Разбор Annex-B и сборка avcC ----------

/// Разрезать Annex-B поток на NAL единицы.
pub fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    for (k, &s) in starts.iter().enumerate() {
        let end = if k + 1 < starts.len() {
            // Отрезать старт-код следующего NAL (длина 3 или 4): максимум
            // три нулевых байта, чтобы не задеть законные нули внутри NAL.
            let mut e = starts[k + 1];
            let mut trimmed = 0;
            while e > s && trimmed < 3 && data[e - 1] == 0 {
                e -= 1;
                trimmed += 1;
            }
            e
        } else {
            data.len()
        };
        if end > s {
            nals.push(&data[s..end]);
        }
    }
    nals
}

fn nal_type(nal: &[u8]) -> u8 {
    if nal.is_empty() {
        0
    } else {
        nal[0] & 0x1f
    }
}

/// Извлечь SPS/PPS из потока (ищем NAL типов 7 и 8).
pub fn extract_sps_pps(bitstream: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut sps = None;
    let mut pps = None;
    for nal in split_annexb(bitstream) {
        match nal_type(nal) {
            7 => sps = Some(nal.to_vec()),
            8 => pps = Some(nal.to_vec()),
            _ => {}
        }
        if sps.is_some() && pps.is_some() {
            break;
        }
    }
    Some((sps?, pps?))
}

/// Собрать avcC-бокс (description для WebCodecs) из SPS/PPS.
/// NAL единицы переводятся в AVCC-формат (4-байтовые длины) — именно его
/// ожидает VideoDecoder при переданном description.
pub fn build_avcc(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(sps.len() + pps.len() + 11);
    out.push(1); // configurationVersion
    out.extend_from_slice(&[
        sps.get(1).copied().unwrap_or(66), // profile
        sps.get(2).copied().unwrap_or(0),  // compat
        sps.get(3).copied().unwrap_or(40), // level
    ]);
    out.push(0xFC | 3); // 6 бит резерв + lengthSizeMinusOne = 3
    out.push(0xE0 | 1); // 3 бита резерв + numSPS = 1
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(sps);
    out.push(1); // numPPS = 1
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(pps);
    out
}

/// Строка кодека для WebCodecs, напр. "avc1.42001f" — из SPS.
pub fn codec_string(sps: &[u8]) -> String {
    let p = sps.get(1).copied().unwrap_or(66);
    let c = sps.get(2).copied().unwrap_or(0);
    let l = sps.get(3).copied().unwrap_or(40);
    format!("avc1.{p:02x}{c:02x}{l:02x}")
}

/// Конвертировать Annex-B NAL-единицы в AVCC (4-байтовые длины перед NAL).
pub fn annexb_to_avcc(bitstream: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bitstream.len());
    for nal in split_annexb(bitstream) {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avcc_layout() {
        let sps = vec![0x67, 0x42, 0x00, 0x1f, 0xaa, 0xbb];
        let pps = vec![0x68, 0xee, 0x3c];
        let avcc = build_avcc(&sps, &pps);
        assert_eq!(avcc[0], 1);
        assert_eq!(avcc[1], 0x42);
        assert_eq!(avcc[2], 0x00);
        assert_eq!(avcc[3], 0x1f);
        assert_eq!(&avcc[6..8], &6u16.to_be_bytes());
    }

    #[test]
    fn annexb_split() {
        let data = vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 4, 5];
        let nals = split_annexb(&data);
        assert_eq!(nals.len(), 2);
        assert_eq!(nal_type(nals[0]), 7);
        assert_eq!(nal_type(nals[1]), 8);
    }
}

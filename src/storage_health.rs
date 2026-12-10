use std::{io, path::Path};

#[derive(Debug)]
pub struct Health {
    pub temperature_c: Option<f64>,
    pub spare_percent: Option<u8>,
    pub percentage_used: u8,
    pub critical_warning: u8,
    pub media_errors: u128,
    pub power_on_hours: u128,
    pub host_write_bytes: Option<u128>,
}

impl Health {
    pub fn lines(&self) -> Vec<String> {
        fn value<T: std::fmt::Display>(value: Option<T>) -> String {
            value.map_or_else(|| "N/A".into(), |value| value.to_string())
        }
        vec![
            format!(
                "NVMe composite temperature: {}",
                value(self.temperature_c.map(|v| format!("{v:.1} °C")))
            ),
            format!(
                "NVMe available spare: {}",
                value(self.spare_percent.map(|v| format!("{v}%")))
            ),
            format!(
                "NVMe endurance used (controller estimate): {}%",
                self.percentage_used
            ),
            format!(
                "NVMe estimated endurance remaining: {}%",
                100_u8.saturating_sub(self.percentage_used)
            ),
            format!(
                "NVMe critical warning flags: 0x{:02x}",
                self.critical_warning
            ),
            format!(
                "NVMe lifetime media/data integrity errors: {}",
                self.media_errors
            ),
            format!("NVMe power-on hours: {}", self.power_on_hours),
            format!(
                "NVMe host writes (rounded bytes): {}",
                value(self.host_write_bytes)
            ),
        ]
    }
}

#[cfg(windows)]
pub fn query(path: &Path) -> io::Result<Health> {
    crate::benchmarks::storage::nvme_health(path).and_then(|bytes| decode(&bytes))
}

#[cfg(not(windows))]
pub fn query(_: &Path) -> io::Result<Health> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows NVMe property provider unavailable",
    ))
}

#[cfg(windows)]
pub fn smart_prediction(path: &Path) -> io::Result<bool> {
    crate::benchmarks::storage::smart_prediction(path)
}

#[cfg(not(windows))]
pub fn smart_prediction(_: &Path) -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn prediction_label(predicted: bool) -> &'static str {
    if predicted {
        "drive reports a failure prediction"
    } else {
        "drive reported no failure prediction"
    }
}

#[cfg(windows)]
pub fn temperature(path: &Path) -> io::Result<i16> {
    crate::benchmarks::storage::storage_temperature(path)
        .and_then(|bytes| decode_temperature(&bytes))
}

#[cfg(not(windows))]
pub fn temperature(_: &Path) -> io::Result<i16> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(windows, test))]
fn decode_temperature(data: &[u8]) -> io::Result<i16> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "short or malformed drive temperature response",
        )
    };
    let header: &[u8; 24] = data
        .get(..24)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())?;
    let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let count = u16::from_le_bytes([header[12], header[13]]) as usize;
    let end = 24 + count * 16;
    if end > size || size > data.len() {
        return Err(invalid());
    }
    for sensor in data[24..end].as_chunks::<16>().0 {
        let index = u16::from_le_bytes([sensor[0], sensor[1]]);
        let value = i16::from_le_bytes([sensor[2], sensor[3]]);
        if index == 0 && (-40..=150).contains(&value) {
            return Ok(value);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "drive temperature sensor index 0 unavailable",
    ))
}

#[cfg(any(windows, test))]
fn decode(data: &[u8]) -> io::Result<Health> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid NVMe health property response",
        )
    };
    let field = |offset: usize| -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            data.get(offset..offset + 4)
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
        ))
    };
    if field(0)? != 48 || field(4)? != 48 || field(8)? != 3 || field(12)? != 2 {
        return Err(invalid());
    }
    let payload = field(24)? as usize;
    let length = field(28)? as usize;
    if payload < 40 || length < 512 {
        return Err(invalid());
    }
    let start = 8_usize.checked_add(payload).ok_or_else(invalid)?;
    let end = start.checked_add(length).ok_or_else(invalid)?;
    let log = data.get(start..end).ok_or_else(invalid)?;
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    let counter =
        |offset| u128::from_le_bytes(log[offset..offset + 16].try_into().expect("checked length"));
    let written = counter(48);
    Ok(Health {
        temperature_c: (1..=473)
            .contains(&kelvin)
            .then(|| f64::from(kelvin) - 273.15),
        spare_percent: (log[3] <= 100).then_some(log[3]),
        percentage_used: log[5],
        critical_warning: log[0],
        media_errors: counter(160),
        power_on_hours: counter(128),
        host_write_bytes: (written != 0)
            .then(|| written.checked_mul(512_000))
            .flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unavailable_and_truncated_temperature() {
        let mut response = [0_u8; 40];
        response[4] = 40;
        response[12] = 1;
        response[26] = 46;
        assert_eq!(decode_temperature(&response).unwrap(), 46);
        response[26..28].copy_from_slice(&i16::MIN.to_le_bytes());
        assert_eq!(
            decode_temperature(&response).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert!(decode_temperature(&response[..39]).is_err());
    }

    #[test]
    fn interprets_nvme_units_and_rejects_bad_descriptor() {
        let mut bytes = vec![0_u8; 560];
        for (offset, field) in [(0, 48_u32), (4, 48), (8, 3), (12, 2), (24, 40), (28, 512)] {
            bytes[offset..offset + 4].copy_from_slice(&field.to_le_bytes());
        }
        bytes[48] = 4;
        bytes[49..51].copy_from_slice(&303_u16.to_le_bytes());
        bytes[51] = 99;
        bytes[53] = 110;
        bytes[96..112].copy_from_slice(&2_u128.to_le_bytes());
        bytes[176..192].copy_from_slice(&123_u128.to_le_bytes());
        bytes[208..224].copy_from_slice(&(u128::MAX - 1).to_le_bytes());
        let health = decode(&bytes).unwrap();
        assert_eq!(health.host_write_bytes, Some(1_024_000));
        assert_eq!(health.power_on_hours, 123);
        assert_eq!(health.media_errors, u128::MAX - 1);
        assert_eq!(health.spare_percent, Some(99));
        assert!((health.temperature_c.unwrap() - 29.85).abs() < 1e-8);
        assert!(health.lines()[3].ends_with("0%"));
        assert!(decode(&bytes[..100]).is_err());
        bytes[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&bytes).is_err());
    }
}

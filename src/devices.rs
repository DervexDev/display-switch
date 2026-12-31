use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct UsbDevice {
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub serial: Option<String>,
}

impl UsbDevice {
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vid, self.pid)
    }
}

#[derive(Debug, Clone)]
pub struct Display {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Standard,
    Lg,
}

impl std::fmt::Display for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Standard => "Standard DDC/CI",
            Self::Lg => "LG alternate",
        })
    }
}

impl Profile {
    pub fn vcp(self) -> u8 {
        match self {
            Self::Standard => 0x60,
            Self::Lg => 0xf4,
        }
    }

    pub fn packet(self, value: u16) -> [u8; 7] {
        let address = match self {
            Self::Standard => 0x51,
            Self::Lg => 0x50,
        };
        let [hi, lo] = value.to_be_bytes();
        let mut bytes = [address, 0x84, 0x03, self.vcp(), hi, lo, 0];
        // 0x37 shifted left for the I2C write address. Include the actual
        // source byte even for LG, which expects 0x50 instead of 0x51.
        bytes[6] = bytes[..6].iter().fold(0x6e, |sum, b| sum ^ b);
        bytes
    }

    pub fn inputs(self) -> &'static [(&'static str, u16)] {
        match self {
            Self::Standard => &[
                ("HDMI 1", 17),
                ("HDMI 2", 18),
                ("DisplayPort 1", 15),
                ("DisplayPort 2", 16),
                ("USB-C", 27),
                ("DVI 1", 3),
                ("DVI 2", 4),
                ("VGA 1", 1),
                ("VGA 2", 2),
            ],
            Self::Lg => &[
                ("HDMI 1", 0x90),
                ("HDMI 2", 0x91),
                ("DisplayPort 1", 0xd0),
                ("DisplayPort 2", 0xd1),
                ("USB-C", 0xd2),
            ],
        }
    }

    pub fn value(self, input: &str) -> Result<u16> {
        let normalized = input.trim().to_ascii_lowercase();
        let key = normalized
            .replace([' ', '-', '_'], "")
            .replace("displayport", "dp");
        let key = match key.as_str() {
            "dp" => "dp1",
            "hdmi" => "hdmi1",
            k => k,
        };
        for &(name, value) in self.inputs() {
            if key
                == name
                    .to_ascii_lowercase()
                    .replace([' ', '-'], "")
                    .replace("displayport", "dp")
            {
                return Ok(value);
            }
        }
        let number = match normalized.strip_prefix("0x") {
            Some(hex) => u16::from_str_radix(hex, 16),
            None => normalized.parse(),
        };
        let Ok(value) = number else {
            bail!(
                "Unknown {self:?} input {input:?}. Use a listed port or a numeric code like 0x11."
            )
        };
        ensure!(value > 0, "Input value must be in 1..=65535");
        Ok(value)
    }

    pub fn describe(self, value: u16) -> String {
        let name = self
            .inputs()
            .iter()
            .find(|(_, n)| *n == value)
            .map_or("custom", |(name, _)| *name);
        format!("{name} (0x{value:02X})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_and_checksum_for_real_inputs() {
        assert_eq!(
            Profile::Lg.packet(0x91),
            [0x50, 0x84, 3, 0xf4, 0, 0x91, 0xdc]
        );
        assert_eq!(
            Profile::Lg.packet(0xd0),
            [0x50, 0x84, 3, 0xf4, 0, 0xd0, 0x9d]
        );
        assert_eq!(
            Profile::Standard.packet(17),
            [0x51, 0x84, 3, 0x60, 0, 17, 0xc9]
        );
    }
    #[test]
    fn input_names_and_raw_codes() {
        assert_eq!(Profile::Lg.value("HDMI-2").unwrap(), 145);
        assert_eq!(Profile::Standard.value("DP").unwrap(), 15);
        assert_eq!(Profile::Standard.value("0xA123").unwrap(), 0xa123);
        assert_eq!(Profile::Lg.value("208").unwrap(), 208);
        assert!(Profile::Lg.value("dvi1").is_err());
        assert!(Profile::Standard.value("0x10000").is_err());
        assert!(Profile::Standard.value("0").is_err());
    }
}

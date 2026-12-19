//! CMSIS-SVD is metadata. Import and browsing never touch the probe.
use super::*;
use std::path::Path;

pub struct Catalog {
    pub device: String,
    pub registers: Vec<Register>,
}

#[derive(Clone)]
pub struct Register {
    pub name: String,
    pub address: u64,
    pub bits: u32,
    pub access: &'static str,
    pub description: String,
    pub fields: Vec<Field>,
    pub blocked: Option<&'static str>,
}

#[derive(Clone)]
pub struct Field {
    pub name: String,
    pub offset: u32,
    pub width: u32,
    pub description: String,
}
impl Field {
    pub fn value(&self, value: u32) -> u32 {
        (value >> self.offset) & (u32::MAX >> (32 - self.width))
    }
}

impl Catalog {
    pub fn load(path: &Path) -> Result<Self> {
        ensure!(
            std::fs::metadata(path)?.len() <= 32 * 1024 * 1024,
            "SVD 超过 32 MiB"
        );
        Self::parse(&std::fs::read_to_string(path)?)
    }

    fn parse(xml: &str) -> Result<Self> {
        ensure!(!xml.contains("<!DOCTYPE"), "不支持含 DTD 的 SVD");
        let config = svd_parser::Config::default()
            .validate_level(svd_parser::ValidateLevel::Disabled)
            .expand_properties(true)
            .expand(true);
        let dev = svd_parser::parse_with_config(xml, &config)?;
        ensure!(dev.address_unit_bits == 8, "仅支持字节寻址的芯片");
        let mut registers = Vec::new();
        for p in &dev.peripherals {
            for r in p.registers() {
                let address = p
                    .base_address
                    .checked_add(r.address_offset.into())
                    .context("SVD 地址溢出")?;
                let bits = r.properties.size.unwrap_or(dev.width);
                let blocked = if r.properties.access.is_some_and(|a| !a.can_read())
                    || r.fields().any(|f| f.access.is_some_and(|a| !a.can_read()))
                {
                    Some("含只写寄存器或字段")
                } else if r.read_action.is_some() || r.fields().any(|f| f.read_action.is_some()) {
                    Some("读取会触发硬件副作用")
                } else if !matches!(bits, 8 | 16 | 32) || address % u64::from(bits / 8) != 0 {
                    Some("暂不支持此宽度或未对齐地址")
                } else if !(0x4000_0000..0x6000_0000).contains(&address)
                    && !(0xe000_0000..0xe010_0000).contains(&address)
                {
                    Some("地址在标准外设窗口之外，仅供浏览")
                } else {
                    None
                };
                let fields = r
                    .fields()
                    .filter(|f| {
                        f.bit_width() > 0
                            && f.bit_offset()
                                .checked_add(f.bit_width())
                                .is_some_and(|end| end <= bits.min(32))
                    })
                    .map(|f| Field {
                        name: f.name.clone(),
                        offset: f.bit_offset(),
                        width: f.bit_width(),
                        description: f.description.clone().unwrap_or_default(),
                    })
                    .collect();
                registers.push(Register {
                    name: format!("{}.{}", p.name, r.name),
                    address,
                    bits,
                    access: r
                        .properties
                        .access
                        .map(|a| a.as_str())
                        .unwrap_or("未指定权限"),
                    fields,
                    blocked,
                    description: r.description.clone().unwrap_or_default(),
                });
            }
        }
        ensure!(!registers.is_empty(), "SVD 中没有寄存器");
        registers.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self {
            device: dev.name,
            registers,
        })
    }
}

impl Register {
    pub(super) fn read(&self, core: &mut Core<'_>) -> Result<u32> {
        if let Some(reason) = self.blocked {
            bail!("{reason}")
        }
        ensure!(control::state(core)? == "halted", "读取前目标已恢复运行");
        let v = match self.bits {
            8 => u32::from(core.read_word_8(self.address)?),
            16 => u32::from(core.read_word_16(self.address)?),
            32 => core.read_word_32(self.address)?,
            _ => bail!("不支持的寄存器宽度"),
        };
        ensure!(control::state(core)? == "halted", "读取时目标已恢复运行");
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svd_inheritance_arrays_fields_and_read_protection() -> Result<()> {
        let xml = r#"<device><name>Chip</name><width>32</width><size>32</size><access>read-write</access><peripherals>
        <peripheral><name>GPIOA</name><baseAddress>0x40000000</baseAddress><registers>
        <register><name>MODE</name><addressOffset>0</addressOffset><fields>
        <field><name>SEL</name><bitRange>[3:2]</bitRange></field></fields></register>
        <register><name>CLR</name><addressOffset>4</addressOffset><readAction>clear</readAction></register>
        <register><name>TX</name><addressOffset>8</addressOffset><access>write-only</access></register>
        <register><dim>2</dim><dimIncrement>4</dimIncrement><name>RX%s</name><addressOffset>12</addressOffset></register>
        </registers></peripheral>
        <peripheral derivedFrom="GPIOA"><name>GPIOB</name><baseAddress>0x40001000</baseAddress></peripheral>
        </peripherals></device>"#;
        let dev = Catalog::parse(xml)?;
        assert_eq!(dev.registers.len(), 10);
        let reg = |name: &str| dev.registers.iter().find(|r| r.name == name).unwrap();
        assert_eq!(reg("GPIOB.RX1").address, 0x40001010);
        assert_eq!(reg("GPIOB.MODE").fields[0].value(12), 3);
        assert!(reg("GPIOA.MODE").blocked.is_none());
        assert!(reg("GPIOB.CLR").blocked.is_some());
        assert!(reg("GPIOA.TX").blocked.is_some());
        assert!(Catalog::parse("<device/>").is_err());
        Ok(())
    }
}

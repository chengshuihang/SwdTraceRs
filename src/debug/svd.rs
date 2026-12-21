//! CMSIS-SVD is metadata. Import and browsing never touch the probe.
use super::*;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone)]
pub struct Catalog {
    pub device: String,
    pub peripherals: Vec<Peripheral>,
}

#[derive(Clone)]
pub struct Peripheral {
    pub name: String,
    pub base_address: u64,
    pub description: String,
    pub registers: Vec<Register>,
}

#[derive(Clone)]
pub struct Register {
    pub name: String,
    pub short_name: String,
    pub address: u64,
    pub offset: u32,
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
    pub enums: Vec<EnumValue>,
}

#[derive(Clone)]
pub struct EnumValue {
    pub name: String,
    pub value: Option<u64>,
    pub is_default: bool,
    pub description: String,
}

impl Field {
    pub fn value(&self, value: u32) -> u32 {
        (value >> self.offset) & (u32::MAX >> (32 - self.width))
    }

    pub fn meaning(&self, value: u32) -> Option<&str> {
        let v = u64::from(self.value(value));
        self.enums
            .iter()
            .find(|e| e.value == Some(v))
            .or_else(|| self.enums.iter().find(|e| e.is_default))
            .map(|e| e.name.as_str())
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
        let mut peripherals = Vec::new();
        for p in &dev.peripherals {
            let mut registers = Vec::new();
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
                        enums: f
                            .enumerated_values
                            .iter()
                            .flat_map(|evs| evs.values.iter())
                            .map(|ev| EnumValue {
                                name: ev.name.clone(),
                                value: ev.value,
                                is_default: ev.is_default.unwrap_or(false),
                                description: ev.description.clone().unwrap_or_default(),
                            })
                            .collect(),
                    })
                    .collect();
                registers.push(Register {
                    name: format!("{}.{}", p.name, r.name),
                    short_name: r.name.clone(),
                    address,
                    offset: r.address_offset,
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
            if registers.is_empty() {
                continue;
            }
            registers.sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.name.cmp(&b.name)));
            peripherals.push(Peripheral {
                name: p.name.clone(),
                base_address: p.base_address,
                description: p.description.clone().unwrap_or_default(),
                registers,
            });
        }
        ensure!(!peripherals.is_empty(), "SVD 中没有寄存器");
        peripherals.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self {
            device: dev.name,
            peripherals,
        })
    }

    pub fn register_count(&self) -> usize {
        self.peripherals.iter().map(|p| p.registers.len()).sum()
    }

    pub fn registers(&self) -> impl Iterator<Item = &Register> {
        self.peripherals.iter().flat_map(|p| p.registers.iter())
    }

    pub fn find(&self, name: &str) -> Option<&Register> {
        self.registers().find(|r| r.name == name)
    }

    /// Minimal read-only GPIO view for the bundled STM32H743 target when no SVD is loaded.
    pub fn builtin_gpio() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let mut peripherals = Vec::new();
            let mut rcc = Vec::new();
            let fields = (0u32..5)
                .map(|i| Field {
                    name: format!("GPIO{}EN", (b'A' + i as u8) as char),
                    offset: i,
                    width: 1,
                    description: format!("GPIO{} 时钟使能", (b'A' + i as u8) as char),
                    enums: Vec::new(),
                })
                .collect();
            rcc.push(Register {
                name: "RCC.AHB4ENR".into(),
                short_name: "AHB4ENR".into(),
                address: 0x5802_44e0,
                offset: 0,
                bits: 32,
                access: "读/写",
                description: "AHB4 外设时钟使能寄存器".into(),
                fields,
                blocked: None,
            });
            peripherals.push(Peripheral {
                name: "RCC".into(),
                base_address: 0x5802_44e0,
                description: "复位与时钟控制".into(),
                registers: rcc,
            });
            for (index, port) in ('A'..='E').enumerate() {
                let base = 0x5802_0000 + index as u64 * 0x400;
                let mut regs = Vec::new();
                let mut push = |short: &str, offset: u32, desc: &str, width: u32, enums: Vec<EnumValue>| {
                    let fields = (0..16)
                        .map(|i| Field {
                            name: format!("{short}{i}"),
                            offset: i * width,
                            width,
                            description: format!("引脚 P{port}{i} 的{desc}"),
                            enums: enums.clone(),
                        })
                        .collect();
                    regs.push(Register {
                        name: format!("GPIO{port}.{short}"),
                        short_name: short.into(),
                        address: base + u64::from(offset),
                        offset,
                        bits: 32,
                        access: "读/写",
                        description: format!("GPIO{port} {desc}寄存器"),
                        fields,
                        blocked: None,
                    });
                };
                let ev = |pairs: &[(&str, u64)]| {
                    pairs
                        .iter()
                        .map(|(name, value)| EnumValue {
                            name: (*name).into(),
                            value: Some(*value),
                            is_default: false,
                            description: String::new(),
                        })
                        .collect::<Vec<_>>()
                };
                push(
                    "MODER",
                    0x00,
                    "模式",
                    2,
                    ev(&[("输入", 0), ("输出", 1), ("复用", 2), ("模拟", 3)]),
                );
                push("OTYPER", 0x04, "输出类型", 1, ev(&[("推挽", 0), ("开漏", 1)]));
                push(
                    "OSPEEDR",
                    0x08,
                    "输出速度",
                    2,
                    ev(&[("低速", 0), ("中速", 1), ("高速", 2), ("超高速", 3)]),
                );
                push(
                    "PUPDR",
                    0x0c,
                    "上下拉",
                    2,
                    ev(&[("浮空", 0), ("上拉", 1), ("下拉", 2)]),
                );
                peripherals.push(Peripheral {
                    name: format!("GPIO{port}"),
                    base_address: base,
                    description: format!("通用输入输出端口 {port}"),
                    registers: regs,
                });
            }
            Catalog {
                device: "STM32H743 (内置 GPIO)".into(),
                peripherals,
            }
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

pub(super) fn read_batch(
    registers: &[Register],
    core: &mut Core<'_>,
) -> Vec<(String, Result<u32>)> {
    registers
        .iter()
        .map(|reg| (reg.name.clone(), reg.read(core)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svd_inheritance_arrays_fields_and_read_protection() -> Result<()> {
        let xml = r#"<device><name>Chip</name><width>32</width><size>32</size><access>read-write</access><peripherals>
        <peripheral><name>GPIOA</name><baseAddress>0x40000000</baseAddress><registers>
        <register><name>MODE</name><addressOffset>0</addressOffset><fields>
        <field><name>SEL</name><bitRange>[3:2]</bitRange>
        <enumeratedValues><enumeratedValue><name>INPUT</name><value>0</value></enumeratedValue>
        <enumeratedValue><name>OUTPUT</name><value>1</value></enumeratedValue></enumeratedValues>
        </field></fields></register>
        <register><name>CLR</name><addressOffset>4</addressOffset><readAction>clear</readAction></register>
        <register><name>TX</name><addressOffset>8</addressOffset><access>write-only</access></register>
        <register><dim>2</dim><dimIncrement>4</dimIncrement><name>RX%s</name><addressOffset>12</addressOffset></register>
        </registers></peripheral>
        <peripheral derivedFrom="GPIOA"><name>GPIOB</name><baseAddress>0x40001000</baseAddress></peripheral>
        </peripherals></device>"#;
        let dev = Catalog::parse(xml)?;
        assert_eq!(dev.peripherals.len(), 2);
        assert_eq!(dev.register_count(), 10);
        assert_eq!(dev.peripherals[0].name, "GPIOA");
        assert_eq!(dev.peripherals[0].registers.len(), 5);
        let reg = |name: &str| dev.find(name).unwrap();
        assert_eq!(reg("GPIOB.RX1").address, 0x40001010);
        assert_eq!(reg("GPIOB.RX1").short_name, "RX1");
        assert_eq!(reg("GPIOB.MODE").fields[0].value(12), 3);
        assert_eq!(reg("GPIOA.MODE").fields[0].meaning(4), Some("OUTPUT"));
        assert_eq!(reg("GPIOA.MODE").fields[0].meaning(0), Some("INPUT"));
        assert!(reg("GPIOA.MODE").blocked.is_none());
        assert!(reg("GPIOB.CLR").blocked.is_some());
        assert!(reg("GPIOA.TX").blocked.is_some());
        assert!(Catalog::parse("<device/>").is_err());
        Ok(())
    }

    #[test]
    fn builtin_gpio_catalog_has_readable_registers() {
        let cat = Catalog::builtin_gpio();
        assert_eq!(cat.peripherals.len(), 6);
        let moder = cat.find("GPIOA.MODER").unwrap();
        assert_eq!(moder.address, 0x5802_0000);
        assert_eq!(moder.fields.len(), 16);
        assert_eq!(moder.fields[1].meaning(4), Some("输出"));
        assert!(cat.find("RCC.AHB4ENR").is_some());
        assert!(cat.registers().all(|r| r.blocked.is_none()));
    }
}

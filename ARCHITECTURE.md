# SwdTrace 软件架构

> 对应 `develop` 分支提交 `f2093a3`。应用源码在 `src/`，共 8,564 行 Rust。本文只描述代码现状。

## 1. 概览

SwdTrace 是运行在 PC 上的 SWD 调试器图形界面，目标是**单核 Cortex-M** 芯片。探针连接、内核控制、内存访问和 Flash 烧写由 probe-rs 完成；DWARF 栈回溯和变量解析由 probe-rs-debug 完成；界面用 egui/eframe 绘制。

| 类别 | 功能 |
| --- | --- |
| 连接 | 扫描 SWD 探针、离线芯片目录（厂商/型号/封装）、热附着、断开 |
| 符号 | 加载 ELF/AXF，离线浏览源码和内联 Thumb 反汇编，源码目录迁移后自动重新定位 |
| 运行控制 | 暂停、继续、复位并停在指定函数或地址、指令级和源码级单步、硬件断点 |
| 现场 | 内核寄存器与故障状态寄存器、调用栈、局部变量、内存读写 |
| 变量 | 全局标量列表、表达式求值与展开、修改 RAM 标量、波形采样与 CSV 导出 |
| 烧写 | ELF / Intel HEX / S-record / BIN 烧写并校验；HEX 只读校验 |
| 外设 | CMSIS-SVD 导入与寄存器浏览；STM32H743 内置 GPIO 寄存器表 |

程序没有使用 probe-rs 的 RTT、ITM、SWO 或半主机通道。"波形"是周期性读内存得到的。

## 2. 依赖

| 依赖 | 版本 | 用途 |
| --- | --- | --- |
| eframe / egui | 0.31.1 | 界面框架，渲染后端 wgpu |
| egui_dock | 0.16 | 可停靠的面板布局 |
| rfd | 0.15 | 原生文件对话框 |
| probe-rs | 0.27.0（vendored） | 探针、会话、内核、内存、Flash 烧写、芯片目标库 |
| probe-rs-debug | 0.27.0 | DWARF 解析、栈回溯、变量求值 |
| gimli / object | 0.31.1 / 0.36.7 | 应用自建的轻量 ELF 与 DWARF 读取（行表、标量索引） |
| capstone | 0.13.0 | Thumb 反汇编 |
| svd-parser | 0.14.10 | CMSIS-SVD |
| anyhow | 1 | 错误类型与上下文 |

**vendored probe-rs。** `vendor/probe-rs` 是 probe-rs 0.27.0 的源码副本（405 个文件），通过 `Cargo.toml` 的 `[patch.crates-io]` 替换 crates.io 上的同名包。这样应用和 probe-rs-debug 用的是同一个 crate 实例，类型一致。它的 USB 后端统一是 `nusb`（另有 `hidapi`），保留了 blackmagic、cmsisdap、espusbjtag、ftdi、jlink、stlink、wlink 驱动。这份副本没有和上游逐文件比对过。

## 3. 目录结构

```text
SwdTraceRs/
├── Cargo.toml               包定义；[patch.crates-io] 把 probe-rs 指向 vendor/
├── assets/                  内嵌的 JetBrains Mono 字体及 OFL 许可证
├── src/
│   ├── main.rs              入口：窗口选项 + eframe::run_native
│   ├── image.rs             ELF/镜像模型：行表、函数表、地址到行的映射、反汇编、源码定位
│   ├── debug/               调试后端，所有 probe-rs 调用都在这里
│   │   ├── mod.rs           Command / Action / Event / State 定义，Device，Symbols
│   │   ├── worker.rs        调试线程 Engine：命令分发、轮询、采样、停机现场采集
│   │   ├── worker/program.rs 烧写流程与"复位后停在"
│   │   ├── control.rs       复位、单步、临时断点
│   │   ├── target_map.rs    芯片内存区域与访问准入
│   │   ├── catalog.rs       芯片目录（只收录单核 Cortex-M）
│   │   ├── inspection.rs    内核寄存器、内存读写
│   │   ├── peripheral.rs    STM32H743 内置 GPIO/RCC 寄存器表
│   │   ├── firmware.rs      烧写镜像的装载、格式解析与校验
│   │   ├── svd.rs           CMSIS-SVD 解析与读取保护
│   │   ├── reset_latch.rs   复位确认用的 DHCSR 状态锁存
│   │   └── watch_expr.rs    表达式求值、Watch 路径读取、标量修改
│   │       ├── arithmetic.rs   表达式词法、语法与运算
│   │       ├── members.rs      只解析选中对象的结构体/数组成员
│   │       └── scalars.rs      全局标量只读索引
│   └── ui/                  界面层
│       ├── mod.rs           App / Desk、面板布局、事件分发、日志
│       ├── toolbar.rs       工具栏、快捷键、动作可用性门控
│       ├── toolbar/icons.rs 工具栏图标绘制
│       ├── editor.rs        源文件列表、断点列表、源码/反汇编视图
│       ├── inspect.rs       调用栈、寄存器、局部变量、表达式、内存面板
│       ├── traces.rs        全局变量面板、波形绘制、CSV 导出
│       ├── peripherals.rs   外设面板（内置表 + SVD）
│       ├── program.rs       烧写对话框
│       └── chip_picker.rs   芯片选择器
└── vendor/probe-rs/         probe-rs 0.27.0 源码副本
```

模块依赖是一条单向链：`ui` 依赖 `debug` 和 `image`；`debug` 依赖 `image`；`image` 只引用 `debug` 中的 `Symbols`。`ui` 不直接调用 probe-rs。

## 4. 总体结构

```text
UI 线程  App / Desk (eframe + egui)
  |  工具栏、停靠面板、对话框、日志
  |  只持有不可变快照：Arc<Image>、Arc<TargetMap>，以及各面板收到的数据副本
  |
  | Command  -->  调试 worker 线程 Engine
  |              sync_channel，容量 1，try_send；busy 时不发
  | Event    <--  调试 worker 线程 Engine
  |              sync_channel，容量 256；UI 每帧 try_recv 排空，worker 发完 request_repaint
  |
调试 worker 线程 Engine
  |  顺序执行命令；每 70 ms 读一次目标状态；实时采样时按采样周期读取
  |  唯一持有 probe-rs 对象：Session / Core / DebugInfo / 栈帧变量缓存
  v
probe-rs (vendor/probe-rs)  -->  SWD 探针  -->  目标芯片

一次性后台线程（UI 发起，结果经 mpsc 回传 UI）：源码行构建、SVD 解析、固件文件导入
```

### 线程规则

- **probe-rs 对象只存在于 worker 线程**（`debug/mod.rs` 顶部注释）。UI 线程拿不到 `Session` 或 `Core`，只能发 `Command`、收 `Event`。
- **UI 到 worker**：`Desk::submit()` 用 `try_send` 投递 `Command`，从不阻塞。投递成功后置 `busy = true`，收到 `Event::Done` 清除。`busy` 期间新的 `Command` 直接丢弃，不排队。
- **worker 到 UI**：`Engine::emit()` 发出 `Event` 并调用 `ctx.request_repaint()`。UI 每帧开头 `receive()` 排空事件。
- **停机现场令牌**：需要停机的动作（`Action`）都包装成 `Command::Stopped(epoch, action)`。`epoch` 是发起时的停机现场编号；worker 先刷新状态再核对，现场已变就拒绝执行。
- **worker 主循环**：有设备时每 70 ms 轮询一次状态，状态没变就不发事件；开启实时采样且目标在运行时按采样周期读取；未连接时等待 60 s。

### 目标状态

```text
Detached --Attach--> Running / Halted { pc, sp, reason }   (读不出状态为 Unknown)
Running / Halted --Disconnect--> Detached
```

状态由 worker 的 `Device::snapshot()` 产生。每次变化 `epoch += 1` 并广播 `Event::State`，同时清空 UI 上的表达式结果和各面板的旧数据。

UI 用三个谓词控制可用性：

- `connected()`：状态不是 `Detached`。
- `stopped()`：已停机且 `busy == false`。
- `available(tool)`：依次检查确认对话框、快捷键窗口、调试线程是否终止、`busy`、是否连接、是否在采样、是否停机。烧写、重置布局、快捷键三项不受 `busy` 影响。

## 5. 命令与事件

### Command（UI 发给 worker）

| Command | 触发 | 作用 |
| --- | --- | --- |
| `Scan` | 启动、扫描按钮 | 列出探针，回 `Event::Probes` |
| `Attach(probe, chip, kHz)` | 热附着 | 打开探针、选 SWD、设速率、附着会话，回 `Event::Attached` |
| `Disconnect` | 断开 | 清理本会话断点并断开 |
| `Halt` | 暂停 | 请求内核暂停 |
| `Load(path)` | 打开 ELF | 读 ELF 并建索引，回 `Event::Loaded` |
| `Breakpoint(at, set)` | 源码圆点、断点列表 | 设置或清除硬件断点，回 `Event::Breakpoints` |
| `Watch(ids, live, ms)` | 全局变量、波形面板 | 设定采样通道、启停、周期 |
| `Stopped(epoch, Action)` | 所有需要停机的操作 | 见下表 |
| `Program(request)` | 烧写对话框 | 可选自动连接，烧写校验，复位到停点 |

### Action（经 `Stopped` 包装，要求目标停机）

| Action | 面板 | 结果事件 |
| --- | --- | --- |
| `Resume` | 继续 | 状态变化 |
| `Step(Step)` | 步入 / 步过 / 步出 | 状态变化、断点列表 |
| `Reset(entry)` | 复位并暂停 | `Notice` |
| `Frame(i)` | 调用栈 | `Locals` |
| `ReadMemory(at, n)` | 内存 | `Memory` |
| `WriteMemory(at, 新值, 原值)` | 内存 | `Notice` |
| `Peripheral(name)` | 外设（内置表） | `Peripheral` |
| `SvdRead(reg)` | 外设（SVD） | `Peripheral` |
| `Evaluate(frame, expr)` | 表达式 · 求值 | `Value` |
| `Expand(frame, expr)` | 表达式 · 展开 | `Members` |
| `Prepare(frame, expr)` | 表达式 · 准备修改 | `Prepared` |
| `Write(frame, expr, 旧值, 新值)` | 表达式 · 写入变量 | `Notice` |
| `Verify(path)` | 校验 HEX | `Notice` |

### Event（worker 发给 UI）

| Event | 携带内容 | UI 的处理 |
| --- | --- | --- |
| `Probes` | 探针列表 | 更新下拉框 |
| `Attached` | `TargetMap`、实际速率 | 保存为 `Arc<TargetMap>`，之后 UI 侧的地址准入都用它 |
| `Loaded` | `Arc<Image>` | 显示文件数和标量数，打开 `main.c` 所在文件 |
| `InvalidateImage` | 无 | 作废镜像、编辑器、波形、断点 |
| `Assembly` | 起始地址、指令字节 | 编辑器显示从目标读回的实时汇编 |
| `State` | 新状态、`epoch` | 更新状态、关闭确认框、停机时定位到 PC |
| `Breakpoints` | 地址集合 | 更新断点列表和源码圆点 |
| `Registers` / `Stack` / `Locals` | 停机现场 | 更新对应面板 |
| `Memory` / `Peripheral` | 地址与数据 | 更新内存、外设面板 |
| `Value` / `Members` / `Prepared` | 求值、展开、待修改项 | 更新表达式面板 |
| `Watch` | 通道、启停、周期 | 配置波形面板 |
| `Sample` | 时间戳、各通道原始字节 | 追加到波形或刷新数值 |
| `Notice` / `Error` | 文本 | 写入日志（蓝 / 红） |
| `Done` | 无 | 清除 `busy` |

每条命令执行完，worker 都会发 `Done`；出错时先发 `Error` 再发 `Done`。

## 6. 调试后端（`src/debug`）

### mod.rs：共享类型与会话

- `Device` 持有 `Session`、本会话安装的断点集合 `owned` 和 `TargetMap`。`Device::open()` 按 VID/PID/序列号唯一定位探针，附着时不主动复位或暂停。`Device` 被丢弃时自动清理本会话断点。
- `Symbols` 是镜像的调试信息：probe-rs-debug 的 `DebugInfo`（没有 DWARF 时为空）加应用自建的 `scalars::Index`。

### worker.rs：Engine

- 命令分发 `execute()`：把 `Command` 翻译成 probe-rs 调用。
- `refresh()`：读内核状态。状态变化时递增 `epoch`、发 `Event::State`；停机时若 PC 没有源码映射，读目标内存最多 256 字节发 `Event::Assembly`。
- `inspect_stop()`：停机后采集现场。先读寄存器；有 DWARF 时用 `DebugInfo::unwind` 回溯，最多保留 32 帧；再读第 0 帧的局部变量，最多 128 个。
- `sample()`：按通道列表读取全局标量。目标运行时用 `try_send` 投递样点，避免 UI 忙时卡住 worker。

### worker/program.rs：烧写

`Engine::program()` 的顺序：

1. 请求里带连接信息时先自动连接。
2. 暂存并校验镜像（`firmware::image_loader`）。
3. 用暂存的字节构建 `Image`，保证调试的就是烧进去的内容。非 ELF 格式得到一个没有源码的空镜像。
4. 校验停点地址在可执行区。
5. 暂停目标。
6. 清除本会话断点、停止采样、作废旧镜像，发 `Event::InvalidateImage`。
7. `loader.commit()`，开启 `verify` 和 `keep_unwritten_bytes`。
8. 发 `Event::Loaded`，再执行 `reset_stop()`。

`reset_stop()` 解析停点（函数名或 `0x` 地址）。STM32H743VI 用 `control::verified_reset`，其它芯片用 `reset_and_halt`。没有停点就停在复位向量并强制显示汇编；有停点则 `run_to` 并核对 PC。

### control.rs：复位与单步

- `run_to()`：装一个临时硬件断点，运行，最长等 3.6 s，然后清掉临时断点。不动已存在的比较器。
- `instruction_step_over()`：读当前指令，是 `bl`/`blx` 就 `run_to(返回地址)`，否则单步一条。
- `source_step()`：源码级步进。单步直到源码位置变化，最多 96 次或 250 ms。步过遇到调用指令改用 `run_to`。没有行号信息时退化为指令单步。步出是回溯取调用者 PC 后 `run_to`。
- `verified_reset()`：仅 STM32H743VI。置 DEMCR 的复位向量捕获位，写 AIRCR 触发系统复位，轮询 DHCSR 最长 1.5 s。`ResetLatch` 要求"先看到新的复位、再看到停机"才算成功，避免把复位前的旧停机状态当成结果。无论成败都恢复 DEMCR。

### target_map.rs：地址准入

从 probe-rs 芯片定义的内存映射里提取当前内核可访问、可读、位于 4 GiB 内的 RAM 和 NVM 区域，记录每个区域是否可写、可执行、是否为 TCM。所有按地址访问的入口都经过它：

| 谓词 | 含义 | 使用者 |
| --- | --- | --- |
| `readable` | 落在单个可读区域 | 内存读、Watch 读 |
| `writable` | 落在单个可写 RAM 区域 | 内存写、变量修改 |
| `sampleable` | RAM 中的 1/2/4/8 字节标量 | 波形采样 |
| `executable` | 可执行区域 | 断点、停点、单步地址检查、反汇编窗口 |
| `check_dcache` | 写之前需要确认数据缓存的芯片与区域 | 内存写、变量修改 |

MMIO 不在这个映射里，所以通用的读写路径碰不到外设寄存器。外设读取只能走 `peripheral.rs` 的白名单或 SVD。

### catalog.rs：芯片目录

基于 probe-rs 内置的芯片库，只收录单核 Cortex-M，按厂商分组，可按型号或封装名搜索。`resolve()` 要求唯一匹配，有歧义的输入会被拒绝。

### inspection.rs：寄存器与内存

- `registers()` 读全部内核寄存器。ARMv7-M、ARMv7E-M 及部分 ARMv8-M 上追加 CFSR、HFSR、MMFAR、BFAR。
- `memory()` 和 `write_memory()` 的规则见第 9 节。

### peripheral.rs：内置外设表

只针对 STM32H743VI：GPIOA 到 GPIOE 的 MODER、OTYPER、OSPEEDR、PUPDR，以及 RCC.AHB4ENR。读 GPIO 之前先确认对应时钟门控已开。

### firmware.rs：烧写镜像

- `FlashFormat::detect()` 按扩展名识别格式。
- S-record 由本模块自行解析：校验长度、校验和、计数记录和终止记录。
- HEX 先归一化（接受 UTF-8 或带 BOM 的 UTF-16，要求有规范的结束记录），再交给 probe-rs 的加载器。
- ELF 经 probe-rs 加载后，核对已暂存字节数等于各 PT_LOAD 段的文件内字节数，防止有段被悄悄跳过。
- BIN 需要起始地址。
- `validate_flash()` 要求所有暂存数据都落在芯片的 NVM 区域。
- `compare()` 是 HEX 校验和烧写后校验共用的只读比对。

### svd.rs：CMSIS-SVD

导入和浏览都不接触探针。拒绝含 DTD 的文件，寄存器扁平命名为 `外设.寄存器`。每个寄存器带一个不可读原因：只写、读取有副作用、宽度或对齐不支持、地址不在标准外设窗口。读取只在目标停机、用户确认 SVD 与芯片型号匹配之后进行。

## 7. 镜像与符号（`src/image.rs`）

`Image::load()` 的处理顺序：

1. 校验是已链接的 32 位小端 ARM ELF。
2. 建函数表。同名但地址不同的函数无法唯一定位，被剔除。
3. 用 gimli 读行表，按文件聚合成"起始地址、结束地址、行号"三元组。`$a`、`$t`、`$d` 映射符号用来剔除混在代码里的字面量数据。
4. 汇总文件列表，再建一个按地址排序的 `ranges`，`location(pc)` 在上面二分查找。
5. 建 `Symbols`。

其它职责：

- `resolve_source()` 处理源码目录迁移：原始绝对路径存在就直接用；否则在 ELF 所在目录向上 5 级找相对路径，再按路径后缀（最多 10 段）匹配。界面的"定位文件"可以手工指定。
- `instructions()` 用 Capstone 解码 ELF 里的 `.text`，供源码视图内联汇编，不访问目标。
- `disassemble()` 解码从目标内存读回的指令，供没有源码映射时的实时汇编。
- `globals` 是全局标量列表，来自 `scalars::Index`。

`Image` 在 worker 和 UI 之间以 `Arc<Image>` 共享，内容不可变。`Symbols` 只有 worker 能访问。

## 8. 表达式与变量读取（`src/debug/watch_expr*`）

### 查找顺序

求值时按下面的顺序找名字，命中就返回，不再往下走：

```text
1. 当前栈帧的局部变量和参数     probe-rs-debug 的栈帧缓存
2. 全局标量                     scalars::Index，直接按地址读
3. 结构体 / 数组全局及成员       members::evaluate_global，只解析选中的对象
4. 回退                         probe-rs-debug 的静态作用域缓存（全部编译单元展开）
```

前三条是应用自建的快速路径，设计意图写在 `scalars.rs` 和 `members.rs` 的文件头注释里：不为读一个变量去构建 probe-rs-debug 的完整静态缓存。第 4 条是遗留的通用路径，用于解引用（`p->x`、`*p`）、位域成员等情况。它的代价见第 12 节。

"准备修改"和"写入"不经过前三条快速路径。修改流程只在栈帧缓存里找局部变量，找不到就落到第 4 条的静态缓存。所以修改任何全局变量都要展开一次，每次修改展开两遍（准备一遍，写入一遍）。

### 表达式语法（`arithmetic.rs`）

支持字面量（十进制、十六进制、八进制、二进制、浮点）、变量名、`.member`、`[下标]`、`*p` 和 `p->x`、一元 `+ - ! ~`、常见二元运算符、到具名标量类型的强制转换、三目运算符。不支持赋值和函数调用。下标在求值时必须能算成常量。

### Watch 读取的预算

`WatchMemory` 是包在内核内存接口外面的只读包装，`resolve()`、`members` 和标量修改都经它读目标：

- 拒绝所有写操作。
- 只读 `TargetMap::readable` 通过的地址，不碰 MMIO。
- 一次求值最多读 32 KiB，展开成员最多读 512 字节。

### 修改标量的流程

1. "准备修改"发 `Action::Prepare`。worker 解析出作用域（局部或全局）、类型、地址、原值，回 `Event::Prepared`。
2. 用户输入新值，确认对话框列出地址、旧值、新值。
3. `Action::Write` 带着期望地址和原值发出去。worker 先检查位置和原值没变，再单次写入并读回核对，不重试。

可修改的条件：可写 RAM 中自然对齐的 1/2/4/8 字节标量，不是 const 或 atomic，地址不与任何已恢复的寄存器值相同（probe-rs-debug 会把仅存在于寄存器中的变量误当作地址）。

### 波形采样

通道来自全局标量列表，最多 6 个，只允许 RAM 中的标量。目标每次停机或通道变化时 worker 读一次；目标运行且开启采样时按周期读（1 到 5000 ms）。停机状态下不周期刷新。波形保留最近 12,000 个点，可缩放、平移、导出 CSV。

## 9. 防护约束

| 约束 | 位置 |
| --- | --- |
| 按地址访问只允许芯片的 RAM 和 Flash 区域 | `TargetMap` |
| 内存读：目标停机，1 到 4096 字节，落在单个可读区域，读前读后核对停机 | `inspection::memory` |
| 内存写：目标停机，1 到 256 字节，单个可写 RAM 区域，写前比对旧值，只按字节写，写后读回，不重试 | `inspection::write_memory` |
| Cortex-M7 / M8 写非 TCM 的 RAM 前确认数据缓存未启用（SWD 访问绕过内核缓存） | `watch_expr::verify_cache` |
| 变量修改的条件见第 8 节 | `watch_expr::edit` |
| Watch 读取只读，有总预算，拒绝 MMIO | `WatchMemory` |
| 硬件断点只操作本会话安装的比较器，设置和清除后都读回确认 | `Device::breakpoint`、`control::clear_owned` |
| 停机动作携带现场编号，现场变化即取消 | `Command::Stopped` |
| 烧写前镜像完整暂存并校验，全部数据必须在 NVM | `firmware::stage`、`validate_flash` |
| HEX 校验只用读取，不加载 Flash 算法，不复位目标 | `firmware::compare` |
| SVD 拒绝 DTD，屏蔽只写和有读副作用的寄存器，读取前确认型号 | `svd::Catalog` |
| 内置 GPIO 表是只读白名单，先查时钟门控 | `peripheral.rs` |
| 输入规模上限：ELF 不超过 512 MiB，源文件 4 MiB，SVD 32 MiB，行表 100 万行，反汇编 2 万条，表达式 256 字节 | 各加载入口 |

## 10. 界面层（`src/ui`）

### 组成

- `App` 实现 eframe 的 `update()`，每帧依次执行：排空事件、画工具栏和状态栏、画面板区、画对话框。
- `Desk` 是所有界面状态的持有者，同时实现 `TabViewer`，每个面板是一个 `Tab` 枚举值对应的绘制函数。
- `Toolbar` 把工具按钮、快捷键和 `Tool` 枚举对应起来，`execute_tool()` 决定一个工具是纯界面操作还是发命令。

### 默认布局

| 区域 | 面板 | 内容 |
| --- | --- | --- |
| 顶部 | 工具栏两行 | 第一行：扫描、探针 / 芯片 / 速率、连接、打开 ELF、重置布局、快捷键。第二行：继续、暂停、步进模式、步入 / 步过 / 步出、"停在"停点、复位、校验 HEX、烧写 |
| 底部 | 状态栏 | `busy` 时的转圈、状态与 PC / SP / 停机原因、SWD 速率、最近一条日志 |
| 左侧，宽约 17% | 源文件、断点 | 文件路径过滤；断点列表 |
| 中部上方，宽约 58%，高约 65% | 源码 / 反汇编 | 源码加内联汇编，或没有源码时的实时汇编；行首圆点切换断点 |
| 中部下方 | 实时波形、内存、日志 | |
| 右侧，宽约 25%，上方 52% | 全局变量、表达式 | |
| 右侧下方 | 寄存器、调用栈、局部变量、外设 | |

布局可以用"重置布局"恢复。三个弹出窗口是"确认目标操作"、"快捷键一览"和烧写对话框。

### 工具到命令的对应

| 工具 | 发出的内容 |
| --- | --- |
| 扫描、热附着、断开、暂停 | `Command::Scan`、`Attach`、`Disconnect`、`Halt` |
| 打开 ELF | 文件对话框，然后 `Command::Load` |
| 继续、步入 / 步过 / 步出 | `Action::Resume`、`Action::Step` |
| 复位并暂停 | 确认后 `Action::Reset(entry)` |
| 校验 HEX | 文件对话框，然后 `Action::Verify` |
| 烧写 | 烧写对话框，然后 `Command::Program` |
| 切换断点 | `Command::Breakpoint` |
| 查找源码、跳转到行、跟随 PC、切换步进模式、重置布局、快捷键 | 纯界面操作，不经过 worker |

### 源码视图（`editor.rs`）

- 打开文件时在后台线程构建行数据，UI 用 `try_recv` 取结果，避免在 UI 线程做反汇编。
- 列表按行虚拟化绘制，每个文件记住滚动位置。
- 找不到源文件时退回汇编，并提示用"定位文件"手工指定。
- 停机位置没有源码映射时显示从目标读回的实时汇编，也可以在汇编行上设断点。

### 其它面板

- 调用栈：点一帧发 `Action::Frame(i)` 换局部变量。
- 局部变量：点变量名填入表达式输入框。
- 表达式：求值结果按表达式文本保存；点结果里的名字会重新求值或展开。
- 内存：选芯片的内存区域或输入地址，读最多 4096 字节；不超过 256 字节时可写入。
- 外设：导入 SVD 后显示 SVD 面板，否则显示内置 GPIO 表。
- 日志：最近 300 条，同时显示在状态栏。

### 外观

深色主题。等宽字体是内嵌的 JetBrains Mono，中文字体从系统字体目录加载（Windows 的微软雅黑或黑体，另有 Linux 和 macOS 的回退路径）。

## 11. 测试

共 34 个单元测试，和被测代码放在同一个文件里。

| 文件 | 数量 | 覆盖内容 |
| --- | --- | --- |
| `debug/firmware.rs` | 6 | S-record、HEX、BIN、ELF 的装载与拒绝条件，比对逻辑 |
| `debug/control.rs` | 4 | 指令宽度、返回地址、临时断点判定与清理、边界检查 |
| `ui/toolbar.rs` | 4 | 快捷键无歧义、工具可用性随状态变化 |
| `debug/inspection.rs` | 3 | 内存读写准入、故障地址有效位 |
| `image.rs`、`reset_latch.rs`、`target_map.rs`、`watch_expr.rs` | 各 2 | 源码重定位、反汇编、复位锁存、内存映射、标量编码 |
| 其余 9 个文件 | 各 1 | 芯片准入、采样准入、GPIO 白名单、SVD 解析、停点解析、表达式运算、图标颜色、波形通道、芯片选择器 |

测试只覆盖纯逻辑，不连接硬件。`firmware.rs` 用 probe-rs 的 `FakeProbe` 模拟会话；`toolbar.rs` 和 `chip_picker.rs` 用 `egui::Context` 跑无窗口的帧。

## 12. 已知限制

1. **只支持单核 Cortex-M 和 32 位小端 ARM ELF。** 芯片目录和 ELF 加载都会拒绝其它目标。
2. **芯片相关的特例只有 STM32H743VI。** 复位确认（`verified_reset`）和内置 GPIO 寄存器表都只对它生效；其它芯片复位用 `reset_and_halt`，外设只能靠 SVD。
3. **采样是周期性读内存，不是硬件跟踪。** 通道不超过 6 个，只限 RAM 标量，周期 1 到 5000 ms。
4. **函数内的 `static` 变量在表达式面板里看不到。** 标量索引只收录编译单元顶层的变量，probe-rs-debug 的静态缓存也不展开函数。
5. **表达式回退路径代价很高。** 两种情况会触发 probe-rs-debug 的全量静态缓存展开：求值时前三条快速路径都没命中（不存在的名字、带解引用的表达式、位域成员）；修改任何全局变量（每次修改两遍）。全量展开会把每个全局数组拆成逐元素的变量，并对每个标量读一次目标内存。对 4 个 HAL + FreeRTOS + LwIP 的 Debug ELF 离线实测（读取按零延迟计）：生成 6.7 万到 20 万个变量，约 8192 次探针读取，release 构建耗 CPU 1.3 到 5.5 秒，debug 构建 11 到 30 秒，另加探针时间。期间 worker 被独占，几乎所有控件禁用。
6. **同一时刻只有一个在途命令。** 命令执行期间除烧写、重置布局、快捷键外的控件全部禁用。

## 13. 构建与运行

- `cargo build` 或 `cargo build --release`。
- release 构建下 `main.rs` 设置了 `windows_subsystem = "windows"`，没有控制台窗口；debug 构建保留控制台。
- probe-rs、probe-rs-debug、capstone 的版本用 `=` 精确锁定，其余依赖是兼容版本范围；实际版本由 `Cargo.lock` 固定。
- 默认芯片 STM32H743VI，默认 SWD 速率 4000 kHz。
- manifest 启用了 x11 和 wayland 特性，字体回退表也包含 Linux 和 macOS 路径，但代码本身不能说明是否在其它平台验证过。

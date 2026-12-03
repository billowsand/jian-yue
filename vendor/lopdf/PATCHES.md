# lopdf 0.38.0（本地补丁版）

本目录是 [lopdf](https://github.com/J-F-Liu/lopdf) 0.38.0 的本地副本，只用于通过
`[patch.crates-io]` 应用一个性能修复。除下列改动外，源码与上游 0.38.0 相同。

## 改动：`src/parser/mod.rs` 的 `indirect_object`

上游用 `input.take_from(offset)` 截取对象所在片段。`nom_locate::LocatedSpan::take_from`
会为计算行列号而扫描整个被跳过的前缀（`Memchr` 统计换行），因此每个对象都要扫描
`offset` 字节；`Reader` 加载对象时按 xref 逐条调用，整体退化为 O(对象数 × 文件大小)。
实测 13 MB / 14000 对象的中文 PDF 仅解析就需 20 s 以上（100 MB 级文件可达 2 分钟）。

修复后直接用 `ParserInput::new_extra(&input.fragment()[offset..], …)` 构造子片段，行列号
在原文件里只用于错误提示，而 `indirect_object` 的错误都已转换为
`Error::IndirectObject { offset }`，因此行为不变。同一个文件解析时间降到约 0.1 s。

## 维护

升级 lopdf 时先确认上游是否已修复该问题；若已修复，删除本目录和 `Cargo.toml` 中的
`[patch.crates-io]` 即可。许可证见 `LICENSE`（MIT，版权归原作者）。

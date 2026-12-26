# 第三方组件与许可

JoyManga 以 [MIT License](LICENSE) 开源。发布产物（APK）内编译了以下第三方组件与字体/图形资产，其版权与许可条款如下。

## opencc-fmmseg

- 用途：搜索关键词的简繁转换
- 版本：0.13.0
- 代码许可：MIT
- 版权：Copyright (c) 2025 Laisuk Lai
- 许可全文：[third_party/opencc-fmmseg-LICENSE.txt](third_party/opencc-fmmseg-LICENSE.txt)

## OpenCC 词典（由 opencc-fmmseg 内嵌）

- 用途：简繁转换所需的字词表，已预编译进应用二进制
- 上游：Open Chinese Convert (OpenCC)
- 许可：Apache License 2.0
- 归属：Copyright © OpenCC contributors
- 许可全文：[third_party/opencc-dictionaries-LICENSE.txt](third_party/opencc-dictionaries-LICENSE.txt)

## IconMCP 图标

- 用途：界面图标（描边、双色与实心矢量图形，已内联进前端代码）
- 来源：IconMCP（https://iconmcp.com），取得于 2026-12-21 至 2026-12-26
- 许可：MIT
- 版权：Copyright (c) 2026 UI8
- 许可全文：[third_party/iconmcp-LICENSE.txt](third_party/iconmcp-LICENSE.txt)

## IconPark 品牌书页图形

- 用途：应用品牌图标中的展开书页基础轮廓（`Office/book-open`，按品牌色重绘）
- 来源：IconPark（https://github.com/bytedance/IconPark）
- 许可：Apache License 2.0
- 版权：Copyright (c) 2020 ByteDance Inc.
- 许可全文：[third_party/opencc-dictionaries-LICENSE.txt](third_party/opencc-dictionaries-LICENSE.txt)

## Google Sans 字体

- 用途：界面西文、数字与符号可变字体（拉丁与常用符号子集）
- 来源：Google Fonts — Google Sans Variable Font
- 许可：SIL Open Font License, Version 1.1（无保留字体名限制）
- 版权：Copyright Google LLC / Google Fonts contributors
- 许可全文：[third_party/google-sans-OFL.txt](third_party/google-sans-OFL.txt)

> opencc-fmmseg 可能对词典内容做过滤、合并或预编译（CBOR/Zstd），但不改变词典的 Apache-2.0 许可。
> 应用内可在「设置 → 关于 → 开源许可」查看上述全文。

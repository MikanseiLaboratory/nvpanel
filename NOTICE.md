# Third-party notices

## NVIDIA NVAPI headers

The NVAPI function IDs in `crates/nvcore/src/api.rs` and the struct layouts in
`crates/nvcore/src/ffi.rs` are derived from NVIDIA's published headers
(`nvapi.h`, `nvapi_interface.h`, `NvApiDriverSettings.h`), which are distributed
under the MIT license:

```
SPDX-FileCopyrightText: Copyright (c) 2019-2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
SPDX-License-Identifier: MIT
```

Source: https://github.com/NVIDIA/nvapi

`NvApiDriverSettings.h` is included verbatim at
`crates/nvcore/header/NvApiDriverSettings.h` because it is the only source of
the driver's own key and display name for each setting id;
`crates/nvcore/build.rs` turns it into a Rust table at build time. Nothing
compiles C.

The other two headers are not part of this repository. Only the ABI facts they
describe (function IDs, struct sizes and field order) are reproduced in Rust.
Because those facts are a substantial portion of the MIT-licensed material, the
copyright notice above is retained for all of them.

The full MIT permission text is reproduced below.

```
Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## GPU driver

`nvapi64.dll` ships with the user's NVIDIA driver and is loaded at runtime. It
is not redistributed with this project.


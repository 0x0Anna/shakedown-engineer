# Third-party notices

Shakedown Engineer is under the [MIT License](./LICENSE). This file covers the work of others
that its source code builds on. The licences of the Rust crates it is compiled with are in
`RUST_CRATE_LICENSES.txt` in the release archives, written by `scripts/crate_licenses.py`.

## Code ported from other projects

### TrackDataAnalysis

<https://github.com/racer-coder/TrackDataAnalysis>, MIT. Ported from Python to Rust:

- the MoTeC `.ld` layout, value conversion and choice of channels to interpolate (`sde-motec`)
- the iRacing `.ibt` reader, with its GPS filter (`sde-ibt`)
- lap detection from beacons and from iRacing's lap counter (`sde-core`), the latter changed since

```text
MIT License

Copyright (c) 2024 Scott Smith

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### itelem

<https://github.com/gmartsenkov/itelem>, MIT or Apache-2.0, used here under MIT.
TrackDataAnalysis states that parts of its iRacing reader are taken from it.

```text
MIT License

Copyright (c) 2023 Georgi Martsenkov

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Documentation and tools relied on

No code of these is in this repository.

- [acr-extrastages](https://github.com/cherrymcgerry/acr-extrastages), MIT or Apache-2.0: its
  documentation of the layout of AC Rally's stage ground, which `sde-acr` reads.
- [acr_telemetry](https://github.com/decnet100/acr_telemetry), PolyForm Noncommercial: writes the
  AC Rally recordings that `sde-acr` reads. The parser was written from its documentation and output.
- [ldparser](https://github.com/gotzl/ldparser), GPL-3.0: used to generate the synthetic `.ld` test
  files and to cross-check the layout.
- [retoc](https://github.com/trumank/retoc), MIT: a separate program that the user installs. The
  app runs it to unpack AC Rally's stages.

## User interface

The app is made with [Slint](https://slint.dev), used under its Royalty-free Desktop, Mobile, and
Web Applications License 2.0.

On Linux, Slint's window library `winit` contains code generated from KDE's window blur protocol
(`blur.xml` in the crate `wayland-protocols-plasma`), which is under LGPL-2.1-or-later. The full source
of this app is public, so it can be rebuilt with a changed version.

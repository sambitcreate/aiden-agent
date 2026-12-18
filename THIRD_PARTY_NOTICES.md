# Third-party notices

## Ghostty / libghostty-vt

Aiden's in-app terminal uses a WebAssembly build of Ghostty's `libghostty-vt`
(`renderer/lib/ghostty-terminal/vendor/ghostty-vt.wasm`) plus a 112-byte PTY
callback trampoline. The browser host is adapted from T3 Code's MIT-licensed
`libghostty-vt` adapter.

Ghostty: Copyright (c) 2024-2026 Mitchell Hashimoto and Ghostty contributors  
T3 Code adapter: Copyright (c) 2026 T3 Tools Inc.

MIT License. See `renderer/lib/ghostty-terminal/GHOSTTY-LICENSE` and
https://github.com/pingdotgg/t3code/blob/main/LICENSE

## opencode-pty

Aiden's persistent integrated terminal daemon bundles the prebuilt `opencode-pty`
v0.6.1 binary from https://github.com/anomalyco/opencode/releases/tag/process-daemon-v0.6.1.

Copyright (c) 2026 James Long

MIT License. See `resources/terminal/LICENSE.opencode-pty.md` and
https://github.com/anomalyco/opencode/blob/dev/packages/process-daemon/LICENSE

## Symbols Nerd Font Mono

Vendored as `renderer/lib/ghostty-terminal/fonts/SymbolsNerdFontMono-Regular.woff2`
for terminal prompt glyphs.

Copyright (c) 2014 Ryan L McIntyre

MIT License. See `renderer/lib/ghostty-terminal/fonts/LICENSE`


## iMCP menu bar mark

The iMCP connector's icon (`renderer/components/settings/mcp-preset-icons.tsx`)
is the path from iMCP's `Assets/icon.svg`, recolored with `currentColor`.
Aiden does not bundle the iMCP app; it runs the copy the person installs.
Source: https://github.com/mattt/iMCP

Copyright 2025 Mattt (https://mat.tt)

MIT License. See https://github.com/mattt/iMCP/blob/main/LICENSE.md

## Umami logo mark

The Umami Analytics connector's icon (`renderer/components/settings/mcp-preset-icons.tsx`)
is the circle and path from Umami's `src/assets/logo.svg`, drawn with `currentColor`.
Source: https://github.com/umami-software/umami

Copyright (c) 2022 Umami Software, Inc.

MIT License. See https://github.com/umami-software/umami/blob/master/LICENSE

## Chart.js

Chart.js is vendored into `resources/generative-ui` for sandboxed Generative UI artifacts.

Copyright (c) 2014-2026 Chart.js Contributors

MIT License. See https://github.com/chartjs/Chart.js/blob/master/LICENSE.md

## Plotly.js

`plotly.js-dist-min` is vendored into `resources/generative-ui` for sandboxed Generative UI artifacts.

Copyright (c) 2016-2026 Plotly, Inc.

MIT License. See https://github.com/plotly/plotly.js/blob/master/LICENSE

## KaTeX

KaTeX (JavaScript, CSS, and fonts) is used in Aiden Markdown and a separate copy is vendored into `resources/generative-ui` for sandboxed Generative UI artifacts.

Copyright (c) 2013-2026 Khan Academy and other contributors

MIT License. See https://github.com/KaTeX/KaTeX/blob/main/LICENSE.txt

## rpiv extensions

Aiden's native extensions adapt interaction and state-management ideas from
`@juicesharp/rpiv-todo`, `@juicesharp/rpiv-advisor`, and `@juicesharp/rpiv-btw`.

Copyright (c) 2026 juicesharp

MIT License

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

## pi-vcc

Ranked compiler adapted from https://github.com/sting8k/pi-vcc, version 0.7.1,
commit `1f1575b6e0a07df51e0a9ea8413394ccac3714ae`.
The upstream README declares MIT licensing; attribution: pi-vcc contributors.
Upstream does not include a separate copyright notice or license file at this commit.

MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## T3 Code browser

The browser feature contract and device viewport presets are adapted from T3 Code.

MIT License

Copyright (c) 2026 T3 Tools Inc.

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

## T3 Code simulator devices

The experimental Simulator tab's device host, toolchain installer, hub proxy,
agent device tools, and agent-device PATH shim (`main/services/devices/`), and
its stream client, simulator controls, and procedural 3D device frame
(`renderer/lib/device-3d/`), are adapted from T3 Code at commit
`1c127066`, under the same MIT license as the T3 Code browser entry above.
The 3D viewer code (device motion, view snapping, framing, interaction,
trackpad, iPhone Duo scene, viewer, controls and display feeds, Android fold
scene, and the trackpad-scroll-end window hook) is adapted from T3 Code at
commit `a6ec88f7` under the same license.
Copyright (c) 2026 T3 Tools Inc. T3's Simulator-derived glyph art is not
included; Aiden's Duo glyphs and procedural fallback bodies
(`hardware-models.ts`, `duo-model.ts`) are original work.

### Bundled device models (Apple Inc.)

`renderer/assets/devices/models/` ships T3 Code's device models unchanged:
`iphone-18-pro.glb`, `iphone-18-pro-max.glb`, `ipad-pro-13-m5.glb`,
`ipad-pro-13-m5-magic-keyboard.glb` and `iphone-duo.glb`. They were converted
by T3 Code from Apple Inc.'s public AR Quick Look (USDZ) product files.
`sources.json` beside them records each source URL, its SHA-256 hash, and the
conversion steps. Author: Apple Inc. No open-source or redistribution licence
has been established for these assets; the owner chose on 2026-10-08 to ship
them as T3 Code does. The models are loaded only when a matching device is
shown in 3D.

The per-device workspace tabs (`renderer/lib/device-tabs.ts`), the floating
device player and its layout (`renderer/components/device-mini-player.tsx`,
`renderer/lib/device-mini-player-layout.ts`), and Quick View docking beside the
chat (`resolveChatCardInset` in `renderer/lib/environment-panel-layout.ts`) are
adapted from T3 Code's right-panel device surfaces and commits `8bbe2bf660`
(floating device streams) and `429c625a85` (workspace card beside chat), under
the same MIT license. Copyright (c) 2026 T3 Tools Inc.

The accessibility-tree overlay (`renderer/lib/device-ax.ts`,
`renderer/components/device-ax-overlay.tsx`) and the iOS event log
(`renderer/lib/device-event-log.ts`, `renderer/components/device-event-log-panel.tsx`)
are adapted from T3 Code at commit `a6ec88f7`, under the same MIT license.

SSH device hosts (`ssh-device-host.ts`, `ssh-device-script.ts`,
`local-ssh-target.ts`), locked helper-version maintenance
(`device-tool-maintenance.ts`), and the SSH hosts, tool-version, and host
diagnostics UI (`renderer/components/settings/simulator-ssh-hosts.tsx`,
`renderer/components/device-host-diagnostics.tsx`) are adapted from T3 Code at
commit `a6ec88f7`, under the same MIT license.

The Android Emulator support (`main/services/devices/android-device-actions.ts`,
the serve-emu stream path in `renderer/lib/device-stream.ts`, Android SDK
discovery, the serve-emu proxy routes, and the Android fold controls in
`renderer/lib/device-fold.ts` and
`renderer/components/device-android-fold-controls.tsx`) is adapted from T3
Code at commit `a6ec88f7`, under the same MIT license. The fold glyphs are
Aiden's own.

The Aiden On The Go simulator viewers (`ios/AidenOnTheGo/Features/Simulators/`,
`ios/AidenOnTheGo/Networking/AidenSimulatorStream.swift` and
`AidenMJPEGMultipartParser.swift`, and the Android
`features/simulators/` and `networking/AidenSimulatorStream.kt`) adapt the
on-demand controls, shake detector and device picker of T3 Code's
`apps/mobile/src/features/devices`, under the same MIT license. Both apps ship
the license as `ThirdPartyNotices/T3Code-LICENSE.txt`.

## three.js

Renders the Simulator tab's 3D device frame. Loaded only when a 3D frame is
first shown.

Copyright (c) 2010-2026 three.js authors

MIT License. https://github.com/mrdoob/three.js/blob/dev/LICENSE

## React Flow (@xyflow/react)

Renders the Create Images canvas. Loaded only when that experimental surface
is opened.

Copyright (c) 2019-2026 webkid GmbH

MIT License. https://github.com/xyflow/xyflow/blob/main/LICENSE

## React Flow runtime dependencies

These packages are bundled with React Flow in the same lazily loaded canvas
chunk, so they are loaded only when the Create Images surface is opened.

- `@xyflow/system@0.0.82`: Copyright (c) 2019-2025 webkid GmbH. MIT License.
  https://github.com/xyflow/xyflow/blob/main/LICENSE
- `zustand@4.5.7`: Copyright (c) 2019 Paul Henschel. MIT License.
  https://github.com/pmndrs/zustand/blob/main/LICENSE
- `classcat@5.0.5`: Copyright (c) Jorge Bucaran. MIT License.
  https://github.com/jorgebucaran/classcat/blob/main/LICENSE.md

### D3 modules (ISC)

`d3-color@3.1.0` (Copyright 2010-2022 Mike Bostock), `d3-dispatch@3.0.1`,
`d3-drag@3.0.0`, `d3-interpolate@3.0.1`, `d3-selection@3.0.0`,
`d3-timer@3.0.1`, `d3-transition@3.0.1` and `d3-zoom@3.0.0` (each Copyright
2010-2021 Mike Bostock) are licensed under the ISC License. https://d3js.org

```text
Permission to use, copy, modify, and/or distribute this software for any purpose
with or without fee is hereby granted, provided that the above copyright notice
and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS
OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER
TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE.
```

### d3-ease (BSD-3-Clause)

`d3-ease@3.0.1` is licensed under the BSD 3-Clause License.
https://github.com/d3/d3-ease/blob/main/LICENSE

```text
Copyright 2010-2021 Mike Bostock
Copyright 2001 Robert Penner
All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

* Neither the name of the author nor the names of contributors may be used to
  endorse or promote products derived from this software without specific prior
  written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## expo-device-hub and agent-device (installed on request)

These are not bundled. After the user consents in the Simulator tab, Aiden
installs the pinned versions with npm into its application data folder.

- `expo-device-hub@0.12.0`: Copyright (c) 2015-present 650 Industries, Inc.
  (aka Expo). MIT License. https://github.com/expo/expo-device-hub
- `agent-device@0.21.12`: Copyright (c) 2026 Callstack. MIT License.
  https://github.com/callstack/agent-device

## Playwright browser selector runtime

The pinned injected selector runtime is bundled for sandboxed browser automation. Copyright Microsoft Corporation. Licensed under the Apache License, Version 2.0; the full license is in `main/services/browser/PLAYWRIGHT-LICENSE`.


## CUA-S1-FORMS and FluidAudio form scorer

Aiden adapts the Cua planner/model interface and FluidAudio Core ML input, output, and model-loading code. The Swift port is modified for Aiden’s bounded local-only helper protocol; no FluidAudio audio runtime is included.

Cua model artifact: https://huggingface.co/FluidInference/cua-s1-forms-coreml/tree/ca2113d260559ee5d2d6463900e39916936aca65 (MIT).

MIT License

Copyright (c) 2025 Cua AI, Inc.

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


FluidAudio source: https://github.com/FluidInference/FluidAudio/tree/87a39dfe4068fef0f1c69bfe704b2b3ef4fbc5bc/Sources/FluidAudio/Decision/CuaS1Forms (Apache-2.0).

                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.

## Node.js glob traversal rules

The segment traversal rules in `main/services/coding-tool-glob-worker.ts` are
adapted from Node.js `lib/internal/fs/glob.js` (Node 22.22.3, plus the Node
24.22 rule that never follows a symlink after `**`), with host-owned bounded
filesystem access. Node.js is licensed under the MIT license:

Copyright Node.js contributors. All rights reserved.
Copyright Joyent, Inc. and other Node contributors. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to
deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
IN THE SOFTWARE.

## json-render core and React (0.21.0)

Source: https://github.com/vercel-labs/json-render. Used for host-owned settings cards in the Electron renderer. Both packages are licensed under Apache-2.0.

                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1.  Definitions.

    "License" shall mean the terms and conditions for use, reproduction,
    and distribution as defined by Sections 1 through 9 of this document.

    "Licensor" shall mean the copyright owner or entity authorized by
    the copyright owner that is granting the License.

    "Legal Entity" shall mean the union of the acting entity and all
    other entities that control, are controlled by, or are under common
    control with that entity. For the purposes of this definition,
    "control" means (i) the power, direct or indirect, to cause the
    direction or management of such entity, whether by contract or
    otherwise, or (ii) ownership of fifty percent (50%) or more of the
    outstanding shares, or (iii) beneficial ownership of such entity.

    "You" (or "Your") shall mean an individual or Legal Entity
    exercising permissions granted by this License.

    "Source" form shall mean the preferred form for making modifications,
    including but not limited to software source code, documentation
    source, and configuration files.

    "Object" form shall mean any form resulting from mechanical
    transformation or translation of a Source form, including but
    not limited to compiled object code, generated documentation,
    and conversions to other media types.

    "Work" shall mean the work of authorship, whether in Source or
    Object form, made available under the License, as indicated by a
    copyright notice that is included in or attached to the work
    (an example is provided in the Appendix below).

    "Derivative Works" shall mean any work, whether in Source or Object
    form, that is based on (or derived from) the Work and for which the
    editorial revisions, annotations, elaborations, or other modifications
    represent, as a whole, an original work of authorship. For the purposes
    of this License, Derivative Works shall not include works that remain
    separable from, or merely link (or bind by name) to the interfaces of,
    the Work and Derivative Works thereof.

    "Contribution" shall mean any work of authorship, including
    the original version of the Work and any modifications or additions
    to that Work or Derivative Works thereof, that is intentionally
    submitted to Licensor for inclusion in the Work by the copyright owner
    or by an individual or Legal Entity authorized to submit on behalf of
    the copyright owner. For the purposes of this definition, "submitted"
    means any form of electronic, verbal, or written communication sent
    to the Licensor or its representatives, including but not limited to
    communication on electronic mailing lists, source code control systems,
    and issue tracking systems that are managed by, or on behalf of, the
    Licensor for the purpose of discussing and improving the Work, but
    excluding communication that is conspicuously marked or otherwise
    designated in writing by the copyright owner as "Not a Contribution."

    "Contributor" shall mean Licensor and any individual or Legal Entity
    on behalf of whom a Contribution has been received by Licensor and
    subsequently incorporated within the Work.

2.  Grant of Copyright License. Subject to the terms and conditions of
    this License, each Contributor hereby grants to You a perpetual,
    worldwide, non-exclusive, no-charge, royalty-free, irrevocable
    copyright license to reproduce, prepare Derivative Works of,
    publicly display, publicly perform, sublicense, and distribute the
    Work and such Derivative Works in Source or Object form.

3.  Grant of Patent License. Subject to the terms and conditions of
    this License, each Contributor hereby grants to You a perpetual,
    worldwide, non-exclusive, no-charge, royalty-free, irrevocable
    (except as stated in this section) patent license to make, have made,
    use, offer to sell, sell, import, and otherwise transfer the Work,
    where such license applies only to those patent claims licensable
    by such Contributor that are necessarily infringed by their
    Contribution(s) alone or by combination of their Contribution(s)
    with the Work to which such Contribution(s) was submitted. If You
    institute patent litigation against any entity (including a
    cross-claim or counterclaim in a lawsuit) alleging that the Work
    or a Contribution incorporated within the Work constitutes direct
    or contributory patent infringement, then any patent licenses
    granted to You under this License for that Work shall terminate
    as of the date such litigation is filed.

4.  Redistribution. You may reproduce and distribute copies of the
    Work or Derivative Works thereof in any medium, with or without
    modifications, and in Source or Object form, provided that You
    meet the following conditions:

    (a) You must give any other recipients of the Work or
    Derivative Works a copy of this License; and

    (b) You must cause any modified files to carry prominent notices
    stating that You changed the files; and

    (c) You must retain, in the Source form of any Derivative Works
    that You distribute, all copyright, patent, trademark, and
    attribution notices from the Source form of the Work,
    excluding those notices that do not pertain to any part of
    the Derivative Works; and

    (d) If the Work includes a "NOTICE" text file as part of its
    distribution, then any Derivative Works that You distribute must
    include a readable copy of the attribution notices contained
    within such NOTICE file, excluding those notices that do not
    pertain to any part of the Derivative Works, in at least one
    of the following places: within a NOTICE text file distributed
    as part of the Derivative Works; within the Source form or
    documentation, if provided along with the Derivative Works; or,
    within a display generated by the Derivative Works, if and
    wherever such third-party notices normally appear. The contents
    of the NOTICE file are for informational purposes only and
    do not modify the License. You may add Your own attribution
    notices within Derivative Works that You distribute, alongside
    or as an addendum to the NOTICE text from the Work, provided
    that such additional attribution notices cannot be construed
    as modifying the License.

    You may add Your own copyright statement to Your modifications and
    may provide additional or different license terms and conditions
    for use, reproduction, or distribution of Your modifications, or
    for any such Derivative Works as a whole, provided Your use,
    reproduction, and distribution of the Work otherwise complies with
    the conditions stated in this License.

5.  Submission of Contributions. Unless You explicitly state otherwise,
    any Contribution intentionally submitted for inclusion in the Work
    by You to the Licensor shall be under the terms and conditions of
    this License, without any additional terms or conditions.
    Notwithstanding the above, nothing herein shall supersede or modify
    the terms of any separate license agreement you may have executed
    with Licensor regarding such Contributions.

6.  Trademarks. This License does not grant permission to use the trade
    names, trademarks, service marks, or product names of the Licensor,
    except as required for reasonable and customary use in describing the
    origin of the Work and reproducing the content of the NOTICE file.

7.  Disclaimer of Warranty. Unless required by applicable law or
    agreed to in writing, Licensor provides the Work (and each
    Contributor provides its Contributions) on an "AS IS" BASIS,
    WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
    implied, including, without limitation, any warranties or conditions
    of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
    PARTICULAR PURPOSE. You are solely responsible for determining the
    appropriateness of using or redistributing the Work and assume any
    risks associated with Your exercise of permissions under this License.

8.  Limitation of Liability. In no event and under no legal theory,
    whether in tort (including negligence), contract, or otherwise,
    unless required by applicable law (such as deliberate and grossly
    negligent acts) or agreed to in writing, shall any Contributor be
    liable to You for damages, including any direct, indirect, special,
    incidental, or consequential damages of any character arising as a
    result of this License or out of the use or inability to use the
    Work (including but not limited to damages for loss of goodwill,
    work stoppage, computer failure or malfunction, or any and all
    other commercial damages or losses), even if such Contributor
    has been advised of the possibility of such damages.

9.  Accepting Warranty or Additional Liability. While redistributing
    the Work or Derivative Works thereof, You may choose to offer,
    and charge a fee for, acceptance of support, warranty, indemnity,
    or other liability obligations and/or rights consistent with this
    License. However, in accepting such obligations, You may act only
    on Your own behalf and on Your sole responsibility, not on behalf
    of any other Contributor, and only if You agree to indemnify,
    defend, and hold each Contributor harmless for any liability
    incurred by, or claims asserted against, such Contributor by reason
    of your accepting any such warranty or additional liability.

END OF TERMS AND CONDITIONS

APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

Copyright 2025 Vercel Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.

## Hermex (iOS transcript follow and streaming reveal)

The iOS transcript's follow latch, UIKit scroll observer, streaming follow
trigger and word-boundary streaming reveal gate are adapted from Hermex
(`ios/AidenOnTheGo/Features/Chat/AidenChatScrollPolicy.swift`,
`ios/AidenOnTheGo/Features/Chat/AidenChatScrollObserver.swift` and
`ios/AidenOnTheGo/Features/Chat/AidenStreamingRevealGate.swift`).

Copyright (c) 2026 Uzair Ansar

MIT License. The full license text ships in the iOS app as
`ios/AidenOnTheGo/Resources/ThirdPartyNotices/Hermex-LICENSE.txt`.

## Hermex (Android streaming reveal and Markdown block splitting)

The Android client's streaming reveal gate
(`android/app/src/main/java/sbtbiswas/AidenOnTheGo/features/chat/AidenStreamingRevealGate.kt`)
and streaming Markdown block splitter
(`android/app/src/main/java/sbtbiswas/AidenOnTheGo/features/chat/AidenStreamingMarkdownSplitter.kt`)
are Kotlin ports of `StreamingRevealGate` and `StreamingMarkdownBlockSplitter`
from Hermex, commit `c9efaa9`.

MIT License

Copyright (c) 2026 Uzair Ansar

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

## Lume

Lume 0.8.0 (`lume.app`, the macOS virtualization CLI Aiden uses for Bot
computers on Apple silicon) is vendored unmodified from the signed release
asset and shipped at `Contents/Helpers/lume.app`. Source:
https://github.com/trycua/cua/tree/lume-v0.8.0/libs/lume. The licence text is
kept at `resources/bot-computers/LICENSE.lume.md`.

MIT License

Copyright (c) 2025 Cua AI, Inc.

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

## cua-driver

cua-driver (Computer Use's signed helper, `Contents/Helpers/CuaDriver.app`) is
vendored unmodified from its signed release. The licence text is kept at
`resources/computer-use/LICENSE.cua-driver.md`.

MIT License

Copyright (c) 2025 Cua AI, Inc.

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

## transcribe.cpp, ggml and koffi (on-device dictation on Apple silicon and Linux)

On Apple silicon Macs and on Linux x64 and arm64, on-device dictation runs GGUF
speech models through `transcribe-cpp` 0.5.2 and its prebuilt libraries
(`@transcribe-cpp/darwin-arm64-metal`, `@transcribe-cpp/linux-x64-cpu-vulkan`
and `@transcribe-cpp/linux-arm64-cpu-vulkan`), which bundle ggml and miniz. The
binding loads them with `koffi` 3.3.3. The native libraries ship unpacked in the
macOS app and in the Linux packages.

transcribe.cpp: Copyright (c) 2026 The transcribe.cpp authors  
ggml: Copyright (c) 2023-2026 The ggml authors  
miniz: Copyright 2013-2014 RAD Game Tools and Valve Software; Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC  
koffi: Copyright (C) 2026 Niels Martignène

MIT License. The package's `licenses/` folder carries each license; see
https://github.com/handy-computer/transcribe.cpp and
https://github.com/Koromix/koffi

## Streaming speech models (downloaded on request)

These models are not bundled. Aiden downloads them from Hugging Face, pinned to
an exact revision and SHA-256, only when the person chooses Download in
Settings → Voice & Speech.

- **Parakeet Unified English 0.6B** (`handy-computer/parakeet-unified-en-0.6b-gguf`,
  Q8_0): converted from NVIDIA's `parakeet-unified-en-0.6b`. Licensed under
  CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Attribution: NVIDIA.
- **Nemotron 3.5 Streaming 0.6B** (`handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf`,
  Q8_0): converted from NVIDIA's Nemotron 3.5 ASR Streaming 0.6B. Licensed
  under the OpenMDW License 1.1 (https://openmdw.ai/license/1-1/).

## pi-web-access (web page extract mode)

The `web_fetch` extract mode follows the field types, the 0.80 confidence
threshold and the text-matching rules of `field-extract.ts` in pi-web-access
v0.45.0 (https://github.com/nicobailon/pi-web-access). Aiden's implementation is
its own code (`main/services/web-extract-core.ts`); no pi-web-access files are
vendored or installed.

Copyright (c) 2025 Nico Bailon

MIT License. See https://github.com/nicobailon/pi-web-access/blob/main/LICENSE

## DESIGN.md linter (@google/design.md 0.4.0)

Design mode checks an app's `DESIGN.md` with the `@google/design.md` package,
pinned at exactly 0.4.0 (https://github.com/google-labs-code/design.md). Only
its `dist/linter/` entry point is loaded, inside a worker thread
(`build/main/design-md-lint-worker.js`); the package's command-line tool is left
out of the app.

Copyright 2026 Google LLC

Apache License 2.0. See https://www.apache.org/licenses/LICENSE-2.0. The
package's `package.json` has no `license` field; the licence is taken from the
`LICENSE` file it ships, which is the Apache License 2.0. It ships no `NOTICE`
file.

The linter bundle inlines these modules, each checked against its npm entry:
unified, bail, extend, is-plain-obj, trough, vfile, vfile-message, devlop,
remark-parse, remark-frontmatter, mdast-util-from-markdown,
mdast-util-frontmatter, mdast-util-to-string, micromark and its `micromark-*`
packages, micromark-extension-frontmatter, unist-util-is, unist-util-visit,
unist-util-visit-parents, unist-util-stringify-position, character-entities,
decode-named-character-reference, escape-string-regexp, fault, format, zod 3,
debug and ms (all MIT License), and yaml (ISC License).

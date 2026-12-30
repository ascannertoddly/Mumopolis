# Third-party notices

Mumopolis is built from the Mumble client and server. Keep this file, and the
notices below, in every source and binary distribution (the installer ships it
and the About dialog shows it).

| Component | Use | License | Obligation |
|---|---|---|---|
| Mumble / Murmur | Client and server base | BSD-3-Clause (below) | Reproduce notice; no endorsement using "The Mumble Developers" |
| Opus | Voice codec | BSD-3-Clause | Reproduce notice |
| RNNoise, SpeexDSP | Noise suppression, echo cancellation | BSD-3-Clause | Reproduce notice |
| Qt 6 | Client and server toolkit | LGPL-3.0 (or commercial) | Ship the license and offer Qt's source. The Windows build links Qt statically, so the complete source and build steps of Mumopolis must be public for users to relink with their own Qt. The Linux packages carry Ubuntu's shared Qt libraries, which can be swapped; their source is Ubuntu's |
| SQLCipher, with SQLite | Encrypted chat database, in the agent | BSD-3-Clause; SQLite is public domain | Reproduce notice |
| OpenSSL | Encryption inside SQLCipher | Apache-2.0 | Reproduce notice |
| WiX Toolset dialogs | The Windows installer's windows | MS-RL | Keep the notice; source at github.com/wixtoolset/wix |
| ZeroC Ice | Mumble's optional remote control | GPL-2.0 | **Not used.** Build with `-Dice=OFF` |

This table names the main parts. The installer build writes the full list of
dependencies, with versions and licenses, to `licenses/dependencies.txt`
(on Linux, `/usr/share/licenses/mumopolis`, with the license of each library
taken from Ubuntu).

## Mumble license

```
Copyright (C) The Mumble Developers

All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright notice,
  this list of conditions and the following disclaimer.
- Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.
- Neither the name of The Mumble Developers nor the names of its
  contributors may be used to endorse or promote products derived from this
  software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE FOUNDATION OR
CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

For questions and inquiries about Mumble's license,
please contact <license@mumble.info>.
```

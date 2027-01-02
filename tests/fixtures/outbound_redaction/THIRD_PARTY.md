# Third-party held-out fixtures

These files are published secret-scanner test strings. They were not written
for this repository. Scanner source code was not copied. Only test strings and
fixture files are vendored, and only from licenses that allow that.

The held-out set is frozen in `heldout/cases.jsonl`, `heldout/documents.jsonl`,
and `heldout/FROZEN.sha256`. Do not edit a case to make a detector pass.

The fixture payloads are stored XOR-then-base64 encoded so the repository
does not contain raw token-shaped strings. The test loader decodes them at
runtime. `heldout/FROZEN.sha256` records the SHA-256 of the decoded content.
The decoded cases are the published test strings named below.

## gitleaks

- Project: https://github.com/gitleaks/gitleaks
- License: MIT
- Copyright: Copyright (c) 2019 Zachary Rice
- Snapshot: `5f6ec56cfa6f8c67648d863582c7ae2f206d5c1c`
- Used:
  - hardcoded true-positive and false-positive strings from
    `cmd/generate/config/rules/*.go`
  - secret-bearing files under `testdata/repos/`, `testdata/archives/files/`,
    and `testdata/repos/symlinks/source_file/id_ed25519`
- Not used: generated samples that exist only at gitleaks config-generation
  time, and `testdata/config/*.toml` rule definitions, which are scanner
  configuration rather than secret fixtures.

MIT notice:

```
MIT License

Copyright (c) 2019 Zachary Rice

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

## detect-secrets

- Project: https://github.com/Yelp/detect-secrets
- License: Apache-2.0
- Copyright: Copyright 2017-2018 Yelp Inc.
- Snapshot: `5e141933554a0b74e7341841f318be21e895339c`
- Used:
  - literal payloads from `tests/plugins/*_test.py`
  - fixture files under `test_data/`

Apache-2.0 notice:

```
Copyright 2017-2018 Yelp Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```

## trufflehog

TruffleHog (`https://github.com/trufflesecurity/trufflehog`) is AGPL-3.0.
Its detector test strings were not vendored.

## Extraction

Strings were extracted from the snapshots above. A row is a hit when the
upstream test marks the payload as a secret, and benign when the upstream test
marks it as a non-secret. Document needles are the secret values present in
those fixture files. Kind labels are assigned from the token shape or the
upstream plugin name.

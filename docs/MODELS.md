# Models

Every model and dataset Hootkey uses, with where it came from and its licence. Only permissive licences (MIT, Apache-2.0, BSD); see the model licensing rule in `BRIEF.md`.

| Model | Purpose | Source URL | Weights licence | Training data and licence | SHA-256 |
| --- | --- | --- | --- | --- | --- |
| YuNet, `face_detection_yunet_2026may.onnx` (229,738 bytes) | Gaze: finds the face, at 320×240 (M4, D-066) | [opencv_zoo/models/face_detection_yunet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet); the file from `https://media.githubusercontent.com/media/opencv/opencv_zoo/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet/face_detection_yunet_2026may.onnx`, the commit that added it | MIT (the zoo's folder). The weights are libfacedetection.train's `onnx/yunet_s_640_640.onnx` at 2b5e61dee, under Apache-2.0 then and BSD-3-Clause since June 2026. The zoo's README names an older commit, a61a428, which has another model | WIDER FACE, CC BY-NC-ND. The five points' labels come from InsightFace's SCRFD, for non-commercial use only | `ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0` |
| Qualcomm's facemap_3dmm ("Facial-Landmark-Detection"), ai-hub-models v0.68.0, ONNX float: `facemap_3dmm.onnx` and `facemap_3dmm.data`, in `facemap_3dmm-onnx-float.zip` (20,195,350 bytes); with the 3D face's `meanFace.npy`, `shapeBasis.npy` and `blendShape.npy` | Gaze: 68 landmarks on the face, for the head's pose (M4, D-066) | [ai-hub-models v0.68.0, facemap_3dmm](https://github.com/quic/ai-hub-models/tree/v0.68.0/src/qai_hub_models/models/facemap_3dmm); the zip from `https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/releases/v0.68.0/facemap_3dmm-onnx-float.zip`; the `.npy` files from `https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/facemap_3dmm/v1/` | BSD-3-Clause, by the v0.68.0 manifest's `license_type`. Up to v0.43.0 (December 2025), compiled assets were under the Qualcomm AI Hub Proprietary License; v0.44.0 (2026-01-13) dropped that. The zip holds no licence file; the manifest names the repository's `LICENSE`, and `THIRD_PARTY_NOTICES.md` has that text | "A proprietary dataset of faces", by the manifest; not released, and its terms aren't known | zip `d58aa155b92d651ac2ce9806ec7eab65102acd345e7c073c3721890684a171f0`; `.onnx` `5800319da096e90886a5aaa968e0d0040a12b1f3bdcb1d3dbd0918ec2c4dbf1e`; `.data` `d91a7580ef8fa19e97f470f198fe12bcf69d062900b3d7020f2e638b87633006`; `meanFace.npy` `e3208f297372c80878910f1bfb2df703efdc6b2beb437d6ad3cbccf864e1976b`; `shapeBasis.npy` `8c037c5615b83369531bc6f6f94d0f7f1b46b36ad41b73002542f9c1be970544`; `blendShape.npy` `15476b06029b948048b1b9aa5273983036e5f185ab1667fd68193d4ebe9b829a` |

The classical baseline in M2 uses no model. The face models came with M4's Spike N ([N-headpose.md](spikes/N-headpose.md)); UI-DETR-1 and the student model arrive in M5.

**The face models' training data isn't permissive.** WIDER FACE and SCRFD's labels are for non-commercial use, and Qualcomm's dataset's terms are unknown. M4 keeps M0's answer 5: permissive weights are enough for the free edition, and before any paid or App Store edition the model is replaced or a lawyer is asked.

## ONNX Runtime

The face models run in Microsoft's ONNX Runtime, on the CPU (D-006). The `ort` crate (=2.0.0-rc.15, MIT OR Apache-2.0) loads its DLL at run time, with its `load-dynamic` feature. So `cargo build` downloads nothing, and the DLL comes from the fetch script below.

| What | Source URL | Licence | SHA-256 |
| --- | --- | --- | --- |
| ONNX Runtime 1.31.1 for Windows x64, `onnxruntime-win-x64-1.31.1.zip` (82,929,944 bytes); from it `onnxruntime.dll` (17,253,728 bytes), `LICENSE` and `ThirdPartyNotices.txt` | [onnxruntime v1.31.1](https://github.com/microsoft/onnxruntime/releases/tag/v1.31.1); the zip from `https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip` | MIT, © Microsoft. `ThirdPartyNotices.txt` lists the other projects' code built into the DLL, under their own licences | zip `5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c`, as the release page publishes it; `onnxruntime.dll` `cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c`; `LICENSE` `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674`; `ThirdPartyNotices.txt` `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622` |

- **Not taken from the zip:** `onnxruntime_providers_shared.dll`. `onnxruntime.dll` doesn't import it, directly or delay-loaded; it bridges to execution providers built as DLLs of their own, such as CUDA's. Also left: the headers, the `.lib` files and the 429 MB `.pdb`.
- **The DLL needs Microsoft's Visual C++ runtime,** version 14.44 or later, since it was linked with that toolset: `MSVCP140.dll`, `MSVCP140_1.dll`, `VCRUNTIME140.dll` and `VCRUNTIME140_1.dll`, by its import table. `hootkey.exe` needs `VCRUNTIME140.dll` too. The zip doesn't carry them; the README says where to get [the newest](https://aka.ms/vc14/vc_redist.x64.exe). Checked on 2026-12-21 on a computer that has it, with stand-ins (D-gvex5):
  - **Without it,** `hootkey.exe` doesn't start, and Windows says that `VCRUNTIME140.dll` was not found.
  - **With only some of the files,** Hootkey runs, but the DLL doesn't load. Calibrating the camera stops, and says why and what the DLL needs.
  - **With an old one,** the DLL crashes the whole process: 14.12, 14.28 and 14.30 did. 14.38 and 14.41 worked in one run each, though they are older than Microsoft asks for. So Hootkey reads `MSVCP140.dll`'s version first. Below 14.38 it doesn't load the DLL, and calibrating says to install the newest. A new version of ONNX Runtime needs that limit checked again.
- **The Windows release zip has the DLL and the models,** in `models` beside `hootkey.exe` (D-gvex5). `release.yml` fetches them with the script below, and a download that fails or doesn't match fails the build. ONNX Runtime's `LICENSE` and `ThirdPartyNotices.txt` are beside the DLL, and `THIRD_PARTY_NOTICES.md` has the `LICENSE` and the models' licences. The macOS zip has none of this: gaze there uses Apple's Vision (D-m94gc).
- **Eigen, in the DLL, is under MPL-2.0,** which isn't one of the permissive licences above. It asks for a pointer to its source, which `THIRD_PARTY_NOTICES.md` gives.

## Fetching the files

`scripts/fetch-models.ps1` (PowerShell 7) downloads ONNX Runtime and the face models, and places what Hootkey needs in `models\` at the repository's root. Git ignores that folder.

```text
models\
  onnxruntime\onnxruntime.dll, LICENSE, ThirdPartyNotices.txt
  face_detection_yunet_2026may.onnx
  facemap_3dmm.onnx, facemap_3dmm.data
  meanFace.npy, shapeBasis.npy, blendShape.npy
```

- **Each download** goes to a new, empty temporary folder of its own. Nothing in it runs. The download's size and SHA-256 must match the ones in the script before anything is taken from it.
- **A zip gives only the entries the script names,** each checked against its own SHA-256 before it's placed. The `.onnx` and `.data` of facemap_3dmm sit side by side, as the `.onnx` reads its weights from the `.data` beside it.
- **A second run** downloads only what's missing or doesn't match.
- **To verify:** `scripts/fetch-models.ps1 -Check` checks each placed file against its SHA-256, downloads nothing, and exits with 1 if any is missing or wrong. `-Dest` puts the files elsewhere.
- **Where Hootkey finds them** at run time (D-068): in `models` beside `hootkey.exe`, then in `%LOCALAPPDATA%\Hootkey\models`, laid out as above. No folder above the program is searched, so a build in `target\` doesn't find the repository's `models\`: fetch with `-Dest "$env:LOCALAPPDATA\Hootkey\models"`. Hootkey loads `onnxruntime.dll` by its full path, and switches off its telemetry, which Microsoft's builds send by default. It logs the folder it uses; `-Check -Dest` with that folder verifies the files it loads, as the first folder with every file wins.
- **The sums are the ones in the tables above.** A new version of a model or of ONNX Runtime changes both the script and this file.
- **Run once on 2026-12-11,** on the Windows machine: all 6 downloads, 103,566,760 bytes, matched their size and SHA-256, and all 9 files were placed. `-Check` then passed. Spike N's tool loaded the runtime and both models from them, with `headpose models --cands pair-track --models models --ort models\onnxruntime\onnxruntime.dll`. Not run from them: inference, and Windows PowerShell 5.1.

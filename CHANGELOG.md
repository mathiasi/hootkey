# Changelog

## [0.6.0](https://github.com/mathiasi/hootkey/compare/v0.5.0...v0.6.0) (2026-12-22)


### Features

* the release zips have the licences of the Rust code built in (D-ckqae) ([#159](https://github.com/mathiasi/hootkey/issues/159)) ([bf0cb1e](https://github.com/mathiasi/hootkey/commit/bf0cb1e2bbbec208e365abc6a63a0d898d9f05c4))
* **win:** "auto" picks the webcam, and keeps to the calibration's (D-rfmhg) ([#160](https://github.com/mathiasi/hootkey/issues/160)) ([a0fc7ec](https://github.com/mathiasi/hootkey/commit/a0fc7ec35ed6a5794b423bd70955ce6f1869ebe2))
* **win:** the Windows zip has what "Camera" needs (D-gvex5) ([#158](https://github.com/mathiasi/hootkey/issues/158)) ([1972eb2](https://github.com/mathiasi/hootkey/commit/1972eb2441af727b5250eee4f13ebb66dc0f880e))
* **win:** vision works on a rotated monitor ([#168](https://github.com/mathiasi/hootkey/issues/168)) ([39b66dd](https://github.com/mathiasi/hootkey/commit/39b66dd6ec99108f957f5af45b3ba42e8dea01e9))


### Bug Fixes

* a gaze thread that panicked is started again (D-dpway) ([#175](https://github.com/mathiasi/hootkey/issues/175)) ([ace0496](https://github.com/mathiasi/hootkey/commit/ace04968a03b4488bc8b4ee73eb26e4638d19ed2))
* a hotkey pressed as calibration ends keeps the keyboard (D-xwap3) ([#181](https://github.com/mathiasi/hootkey/issues/181)) ([c8952bb](https://github.com/mathiasi/hootkey/commit/c8952bb8b9d6030444fee37c80ac6d56ce73f417))
* a hotkey pressed as the last hints end keeps the keyboard (D-r8dft) ([#180](https://github.com/mathiasi/hootkey/issues/180)) ([fb9b56a](https://github.com/mathiasi/hootkey/commit/fb9b56a716385795a5e88b7aef25ca9dfbbfeb87))
* a short alphabet labels the nearest elements instead of none ([#163](https://github.com/mathiasi/hootkey/issues/163)) ([c91b7f4](https://github.com/mathiasi/hootkey/commit/c91b7f481d50ddcfea1f09d7b3ddaa2787184d37))
* hints recover from moved windows, hung apps, lost capture and failed starts ([#166](https://github.com/mathiasi/hootkey/issues/166)) ([2cafe0b](https://github.com/mathiasi/hootkey/commit/2cafe0bdf43e17a22f16bb9a896e81975f29453f))
* **mac:** an app that can't be watched at first is tried again ([#161](https://github.com/mathiasi/hootkey/issues/161)) ([eab6960](https://github.com/mathiasi/hootkey/commit/eab6960f61411ae17ff3897085ceb50f8bf97970))
* **mac:** most text another program types is no longer read as label keys (D-qars4) ([#177](https://github.com/mathiasi/hootkey/issues/177)) ([8d2669c](https://github.com/mathiasi/hootkey/commit/8d2669c74732054bc60dab9eb6529ddb11c3df7a))
* the watchdog can give the keyboard back while the hints start and stop (D-073) ([#179](https://github.com/mathiasi/hootkey/issues/179)) ([0e5fe2b](https://github.com/mathiasi/hootkey/commit/0e5fe2b39603e26dc4048839c7f1afea2fed57af))
* **win:** a panic in a keyboard or mouse hook no longer ends Hootkey (D-r3p9b) ([#173](https://github.com/mathiasi/hootkey/issues/173)) ([27003c1](https://github.com/mathiasi/hootkey/commit/27003c11bb52f41daf27664347866aa57d023ec4))
* **win:** hint clicks follow swapped mouse buttons ([#165](https://github.com/mathiasi/hootkey/issues/165)) ([2ebfe5b](https://github.com/mathiasi/hootkey/commit/2ebfe5b90dd285d44b2e786f6b699632eb61458e))
* **win:** hints that couldn't start are tried again (D-059) ([#178](https://github.com/mathiasi/hootkey/issues/178)) ([306e889](https://github.com/mathiasi/hootkey/commit/306e8895bf988bf66b93320b1490ef0422a7c691))
* **win:** hootkey.exe starts without Media Foundation (D-s5rax) ([#169](https://github.com/mathiasi/hootkey/issues/169)) ([c76e64f](https://github.com/mathiasi/hootkey/commit/c76e64ff91acab7913a6a989915f8ddf0c5df733))
* **win:** hootkey.exe starts without the Visual C++ runtime (D-x6e8d) ([#170](https://github.com/mathiasi/hootkey/issues/170)) ([2d571ca](https://github.com/mathiasi/hootkey/commit/2d571caeb11d32831af560124597089940ea46c7))
* **win:** no vision hints on a rotated monitor, where they landed wrong ([#167](https://github.com/mathiasi/hootkey/issues/167)) ([216a2e4](https://github.com/mathiasi/hootkey/commit/216a2e4250fbe2188f74868d54f31a5b27289077))
* **win:** right Shift counts as Shift ([#162](https://github.com/mathiasi/hootkey/issues/162)) ([25f88a2](https://github.com/mathiasi/hootkey/commit/25f88a23198cf8c346627d4c9e3d9d1006f6a366))
* **win:** text another program types as Unicode is no longer read as keys ([#164](https://github.com/mathiasi/hootkey/issues/164)) ([c014b3a](https://github.com/mathiasi/hootkey/commit/c014b3aede401d44897d8d2aa18d0ea56e6dd939))

## [0.5.0](https://github.com/mathiasi/hootkey/compare/v0.4.2...v0.5.0) (2026-12-21)


### Features

* calibration on the Mac, from the menu (M4 step 11, D-tsb3w) ([#153](https://github.com/mathiasi/hootkey/issues/153)) ([6eee3fc](https://github.com/mathiasi/hootkey/commit/6eee3fcc7c2fbee310b6051ef74be29e3e17b343))
* **mac:** gaze picks the display, and "Camera" in the menu switches it (M4 step 12, D-d2evh) ([#154](https://github.com/mathiasi/hootkey/issues/154)) ([67e073a](https://github.com/mathiasi/hootkey/commit/67e073ad9f57d61b41c8788754576071f9b12211))
* the gaze source on the Mac, behind the same GazeSource as Windows (M4 step 10, D-agt28) ([#152](https://github.com/mathiasi/hootkey/issues/152)) ([dbac8e2](https://github.com/mathiasi/hootkey/commit/dbac8e2c7c042020a6b02a601789ec4fce85c38e))


### Bug Fixes

* **mac:** another Hootkey's hint panels no longer hide every window ([#156](https://github.com/mathiasi/hootkey/issues/156)) ([1d662ec](https://github.com/mathiasi/hootkey/commit/1d662ecde542519eb8874d0699fd9ad6496cfd46))
* **mac:** only the whole Mac counts as Accessibility on macOS 27.3 (D-hht88) ([#151](https://github.com/mathiasi/hootkey/issues/151)) ([0481c69](https://github.com/mathiasi/hootkey/commit/0481c6984102b2af94877168326b45ed584f437a))
* **win:** hints that can't run pause gaze, as on the Mac (D-tpvqk) ([#155](https://github.com/mathiasi/hootkey/issues/155)) ([33fe557](https://github.com/mathiasi/hootkey/commit/33fe55771a4b5911cb38245a6e38262155046ce1))


### Performance Improvements

* **mac:** hints show sooner with vision on (D-n8e97) ([#145](https://github.com/mathiasi/hootkey/issues/145)) ([b283498](https://github.com/mathiasi/hootkey/commit/b2834984da8680c7939e2456823eceaaf79f7015))

## [0.4.2](https://github.com/mathiasi/hootkey/compare/v0.4.1...v0.4.2) (2026-12-19)


### Bug Fixes

* **a11y:** hidden web checkboxes get their drawn box on Windows ([#142](https://github.com/mathiasi/hootkey/issues/142)) ([973fbd8](https://github.com/mathiasi/hootkey/commit/973fbd81bee8e7cc6d62cbf655694ad3acc61f93))
* **mac:** a lost key-up after Shift + Caps Lock no longer swallows the next Caps Lock press ([#138](https://github.com/mathiasi/hootkey/issues/138)) ([036a896](https://github.com/mathiasi/hootkey/commit/036a8961a8b9fd8ccfb8a487db4a06eb3f9580f4))
* **mac:** a panic in an event tap lets the key through, and a click waits for the cursor ([#139](https://github.com/mathiasi/hootkey/issues/139)) ([32e5fd8](https://github.com/mathiasi/hootkey/commit/32e5fd849117c152c0330f1887a3829e2be986aa))
* **win:** vision finds its graphics adapter again after a driver update ([#140](https://github.com/mathiasi/hootkey/issues/140)) ([5ca4936](https://github.com/mathiasi/hootkey/commit/5ca4936e6c288329ec11eb0b6ca02439ea36f189))
* **win:** vision is tried again after it couldn't start with the hints ([#143](https://github.com/mathiasi/hootkey/issues/143)) ([fc995c6](https://github.com/mathiasi/hootkey/commit/fc995c6ad9378ce2fa12df0433f0bade465fde83))
* **win:** vision's reads follow capture to another GPU ([#144](https://github.com/mathiasi/hootkey/issues/144)) ([2448834](https://github.com/mathiasi/hootkey/commit/2448834afb4beb51daba014d19aba99604b693dc))

## [0.4.1](https://github.com/mathiasi/hootkey/compare/v0.4.0...v0.4.1) (2026-12-19)


### Bug Fixes

* **gaze:** run the models 5 times a second on a 7.5 fps camera ([#117](https://github.com/mathiasi/hootkey/issues/117)) ([0a739db](https://github.com/mathiasi/hootkey/commit/0a739db89da36cbeb85bc04ea247752b77979ec2))
* keep at most two 5 MB files of invokes.jsonl and exits.jsonl, with whole lines ([#121](https://github.com/mathiasi/hootkey/issues/121)) ([f264ab2](https://github.com/mathiasi/hootkey/commit/f264ab28dd7176caa7a1cbade91a37678972a164))
* restart hints after a worker's panic, retry an unreadable gaze.json, and read battery saver soundly ([#120](https://github.com/mathiasi/hootkey/issues/120)) ([3672bff](https://github.com/mathiasi/hootkey/commit/3672bffc53a94015b612cd7b5f9a1ab3122f72e5))
* the Windows and Mac apps agree on stops and display changes, and share the code ([#123](https://github.com/mathiasi/hootkey/issues/123)) ([a90be20](https://github.com/mathiasi/hootkey/commit/a90be200e8c6eb5afde230c1506a7ea63b74168a))
* **win:** a lost key-up no longer swallows the key's next press ([#119](https://github.com/mathiasi/hootkey/issues/119)) ([795d26e](https://github.com/mathiasi/hootkey/commit/795d26e9365d6776e9b77a338a41777ebb16cccb))
* **win:** the overlay comes back after a GPU reset, and says when it can't draw ([#130](https://github.com/mathiasi/hootkey/issues/130)) ([a0396db](https://github.com/mathiasi/hootkey/commit/a0396db51c3a76f8c17815373a79c3c6957281d2))


### Performance Improvements

* **mac:** fewer wakeups at idle, about 3 a second instead of 8 (D-un76w) ([#116](https://github.com/mathiasi/hootkey/issues/116)) ([1811ff9](https://github.com/mathiasi/hootkey/commit/1811ff917dd209639144261963da54ab15f9b28f))
* **tilecache:** join only elements, and look only at tiles nearby ([#127](https://github.com/mathiasi/hootkey/issues/127)) ([427a2c1](https://github.com/mathiasi/hootkey/commit/427a2c1d4da4207f7070d2ed154ed29b7dabc328))

## [0.4.0](https://github.com/mathiasi/hootkey/compare/v0.3.0...v0.4.0) (2026-12-19)


### Features

* **mac:** ask for Screen Recording, once and as optional ([#112](https://github.com/mathiasi/hootkey/issues/112)) ([9f60eef](https://github.com/mathiasi/hootkey/commit/9f60eef27888ed9f07135d70aee0bd1f7161b552))
* **mac:** show vision's hints in the Mac app ([#110](https://github.com/mathiasi/hootkey/issues/110)) ([289470a](https://github.com/mathiasi/hootkey/commit/289470ae917b25a31dd7706efb1b35cc40d5cf5b))
* **mac:** vision follows power, a lock, sleep and full-screen apps ([#111](https://github.com/mathiasi/hootkey/issues/111)) ([e84ad77](https://github.com/mathiasi/hootkey/commit/e84ad778c63e508fc86ab00446ea8cc65214652e))


### Bug Fixes

* **mac:** a stuck menu bar icon, Screen Recording checks that hang or loop, and macOS 14 as the minimum (D-u5hvd, D-qtxyx) ([#128](https://github.com/mathiasi/hootkey/issues/128)) ([f5c4641](https://github.com/mathiasi/hootkey/commit/f5c46418b82d31f3b9c69a56501859f0bd66bde1))

## [0.3.0](https://github.com/mathiasi/hootkey/compare/v0.2.1...v0.3.0) (2026-12-17)


### Features

* Caps Lock is the Mac's hotkey too, remapped to F18 while Hootkey listens (Spike I run 8, D-072) ([#77](https://github.com/mathiasi/hootkey/issues/77)) ([7b8c9c9](https://github.com/mathiasi/hootkey/commit/7b8c9c963417d8254b3cd3ddd3c9485f633a820c))
* **mac:** Apple's status items get accessibility hints: the menu bar's walk goes into status item bars down to depth 3 (D-076) ([#98](https://github.com/mathiasi/hootkey/issues/98)) ([0abbe63](https://github.com/mathiasi/hootkey/commit/0abbe632ef95e2de0f9ccedd599f804a0d67eb63))


### Bug Fixes

* a wrong-typed value or unknown key in config.toml no longer resets every setting (D-074) ([#96](https://github.com/mathiasi/hootkey/issues/96)) ([e8ad2d1](https://github.com/mathiasi/hootkey/commit/e8ad2d1383127940fd26e4df1b0d65bcf7d32b6f))
* **gaze:** end a camera read that never returns on an off, a pause or the stall (D-071) ([#75](https://github.com/mathiasi/hootkey/issues/75)) ([694bd80](https://github.com/mathiasi/hootkey/commit/694bd8006672ddc6fc4b321fd961f00aef353168))
* **mac:** hints on sheets and popovers, such as Photos' export dialog ([#100](https://github.com/mathiasi/hootkey/issues/100)) ([34918bd](https://github.com/mathiasi/hootkey/commit/34918bdbac2176819cb920cd41b2653727710783))
* **tray:** tray-icon 0.28, so using the tray no longer leaves a 15 ms timer on the main thread ([#102](https://github.com/mathiasi/hootkey/issues/102)) ([b16b498](https://github.com/mathiasi/hootkey/commit/b16b498611ba046005cae99409983cd8e64d1c53))
* vision's hints still show on a monitor where accessibility failed (D-077) ([#99](https://github.com/mathiasi/hootkey/issues/99)) ([4eff4e4](https://github.com/mathiasi/hootkey/commit/4eff4e4b26c1e36370e5d9516314495e280cc083))
* **win:** give back the keyboard and hide the hints when the main thread hangs (D-073) ([#95](https://github.com/mathiasi/hootkey/issues/95)) ([e8c760e](https://github.com/mathiasi/hootkey/commit/e8c760e54bfb1d2f519e6dc2c809484a955aa88a))
* **win:** no vision hints left over in Task View or after a window switch (D-079, D-080) ([#104](https://github.com/mathiasi/hootkey/issues/104)) ([73d7214](https://github.com/mathiasi/hootkey/commit/73d721479d7b6a12765882f225b74db87bf82f27))
* **win:** no vision hints on the desktop's wallpaper (D-078) ([#103](https://github.com/mathiasi/hootkey/issues/103)) ([3e3ca3a](https://github.com/mathiasi/hootkey/commit/3e3ca3a1e59bfff2b51367b302e517f6173d2a58))

## [0.2.1](https://github.com/mathiasi/hootkey/compare/v0.2.0...v0.2.1) (2026-12-11)


### Bug Fixes

* end a hint session on a mouse click or scroll, or when another app or Space comes to the front (D-064) ([#67](https://github.com/mathiasi/hootkey/issues/67)) ([9aab6e0](https://github.com/mathiasi/hootkey/commit/9aab6e0132ed12727e2df72e4ad6000fd253e7fe))
* F13 to F24 as the hotkey (F13 to F20 on the Mac), and the owl's dot for a bad config value (D-065) ([#68](https://github.com/mathiasi/hootkey/issues/68)) ([8d2123d](https://github.com/mathiasi/hootkey/commit/8d2123db67867183985bca2aafd9be1c94782ae6))
* **mac:** the Dock's hints after a display change, and saving hints for reports ([#65](https://github.com/mathiasi/hootkey/issues/65)) ([d76e4d3](https://github.com/mathiasi/hootkey/commit/d76e4d3c20aebe816ecd47810189a6143247dcd1))
* the Mac's hints with ⌘⇧5's screenshot UI up and in Mission Control (D-062) ([#64](https://github.com/mathiasi/hootkey/issues/64)) ([03083c7](https://github.com/mathiasi/hootkey/commit/03083c785bc85092668186279ec229070c6617f5))

## [0.2.0](https://github.com/mathiasi/hootkey/compare/v0.1.0...v0.2.0) (2026-12-10)


### Features

* **win:** a signed uiAccess build for apps that run as administrator (D-048) ([#61](https://github.com/mathiasi/hootkey/issues/61)) ([c02df15](https://github.com/mathiasi/hootkey/commit/c02df15f661e66ffc589d63a9e256082bfd45a7b))

## 0.1.0 (2026-12-09)


### Features

* GitHub Releases with Windows and macOS builds (D-060) ([#54](https://github.com/mathiasi/hootkey/issues/54)) ([1f0394c](https://github.com/mathiasi/hootkey/commit/1f0394ce395ee37e105cf9e857400d3dbda220ca))

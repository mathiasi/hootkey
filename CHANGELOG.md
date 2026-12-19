# Changelog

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

<div align="center">

<img src="docs/rewind-mark.svg" alt="" width="80" height="80">

# Rewind

**Save the last minute. Keep the moment, not the whole session.**

A Windows replay buffer, screen recorder, and clip editor written in Rust.

[![Download for Windows](https://img.shields.io/badge/Download-Windows%2011%20x64-238636?style=for-the-badge)](https://github.com/spoofer8/rewind/releases/latest)

[Quick start](#quick-start) · [Controls](#controls) · [Audio and privacy](#audio-and-privacy) · [Build from source](#build-from-source)

</div>

## From screen to clip

| Capture | Review | Export |
| :--- | :--- | :--- |
| Rewind runs in the tray and keeps a rolling, hardware-encoded replay in memory. Save it with a hotkey or start a longer recording. | Scrub the waveform timeline, trim a range, and adjust the game, voice chat, mic, and other tracks separately. | Save a trimmed, mixed MP4 next to the original, or upload it to your own Fireshare server. |

<a name="getting-started"></a>

## Quick start

1. Download the **Windows x64 ZIP** from [Releases](https://github.com/spoofer8/rewind/releases/latest) and extract it to a folder you plan to keep. Rewind is portable and unsigned.
2. Run `rewind.exe`. It starts buffering in the tray. Press <kbd>Alt</kbd> + <kbd>F10</kbd> to save a replay.
3. To review or export clips, place the files below beside `rewind.exe`, then press <kbd>Alt</kbd> + <kbd>Z</kbd> to open the viewer. **Recording alone doesn’t need either download.**

| File | What it adds | Where to get it |
| :--- | :--- | :--- |
| `libmpv-2.dll` | Clip playback | Windows x64 **libmpv** from [mpv’s installation page](https://mpv.io/installation/). The standalone `mpv.exe` won’t work in its place. |
| `ffmpeg.exe` | Thumbnails, waveforms, and export | A [Windows x64 FFmpeg build](https://ffmpeg.org/download.html#build-windows). Export uses `h264_nvenc`, `h264_amf`, or `h264_mf`. |

> [!NOTE]
> Rewind targets **Windows 11 x64** and needs a GPU driver that exposes hardware H.264 encoding through Media Foundation. The release was tested on NVIDIA; AMD has not been hardware-verified.

## Controls

| Default shortcut | Action |
| :--- | :--- |
| <kbd>Alt</kbd> + <kbd>F10</kbd> | Save a replay (60 seconds by default) |
| <kbd>Alt</kbd> + <kbd>F9</kbd> | Start or stop recording |
| <kbd>Alt</kbd> + <kbd>Z</kbd> | Open the clip window |
| <kbd>F</kbd> or <kbd>F11</kbd> | Toggle fullscreen in the viewer |
| <kbd>I</kbd> / <kbd>O</kbd> | Set the start / end of the selection |

Drag the ruler to scrub. Drag across a waveform to select a range, drag its edges to adjust it, or right-click the timeline to clear it. Closing the viewer leaves the tray recorder running.

In **Settings**, you can choose a monitor and clip folder, set the replay length, frame rate and bitrate, record new shortcuts, or change the window’s translucency. The defaults are **60 seconds · 60 FPS · 60 Mbps**. Start with Windows is enabled by default. Changing capture settings clears the current replay.

## Audio and privacy

Saved recordings contain a full mix plus separate **Game**, **Voice chat**, **Microphone**, and **Other** tracks. Set each source to **Automatic**, **Off**, or a specific input or output. An output captures everything played through that device. Set the microphone to **Off** if you don’t want it recorded.

Rewind captures the entire selected screen, including visible windows and notifications. The rolling buffer stays in memory until you save it. Clips are saved to `Videos\Rewind` by default; settings and logs are under `%APPDATA%\rewind`.

**Sharing is off by default.** To enable it, add your own HTTPS [Fireshare](https://github.com/ShaneIsrael/fireshare) server and upload token, then choose **Share** on a clip.

## Build from source

Install stable Rust with the MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++**. From the repository root:

```powershell
cargo build --locked --release --bin rewind
cargo test --locked
```

The binary is `target\release\rewind.exe`. Integration tests need `ffmpeg` with `libx264` and `ffprobe` on `PATH`.

<details>
<summary>How capture works</summary>

Windows Graphics Capture feeds frames through D3D11 to a Media Foundation hardware H.264 encoder. Rewind keeps compressed packets rather than raw frames in the replay buffer and uses WASAPI for audio capture. CPU and memory use vary with screen activity, video settings, and hardware.

</details>

<details>
<summary>Troubleshooting</summary>

- **Shortcut doesn’t work:** check for conflicts with another app, or record a different shortcut in Settings.
- **Viewer doesn’t open:** check that `libmpv-2.dll` is beside `rewind.exe`, not just `mpv.exe`.
- **Capture or save failed:** check `%APPDATA%\rewind\rewind.log`. Remove private paths and other personal details before posting a log publicly.

</details>

The source is public; no open-source license has been selected for Rewind. The separately downloaded tools have their own licenses.

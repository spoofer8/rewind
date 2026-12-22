# Rewind

A Windows replay buffer, screen recorder, and clip editor written in Rust. Leave it in the tray, save the last minute with a hotkey, then trim the clip and balance game audio, voice chat, and mic without opening a full video editor.

**[Download for Windows x64](https://github.com/spoofer8/rewind/releases/latest)** · [Setup](#getting-started) · [Build from source](#build-from-source)

## Getting started

1. Download `rewind-v0.1.0-windows-x64.zip` from Releases and extract it to a permanent folder. Rewind is portable and the executable is unsigned.
2. For the clip viewer, place `libmpv-2.dll` from a Windows x64 **libmpv** build linked from [mpv's installation page](https://mpv.io/installation/) beside `rewind.exe`. The standalone `mpv.exe` is not a substitute.
3. For thumbnails, waveforms, and export, place `ffmpeg.exe` from a Windows x64 build linked from [FFmpeg's download page](https://ffmpeg.org/download.html#build-windows) in the same folder. Export needs a build with an H.264 hardware encoder such as `h264_nvenc`, `h264_amf`, or `h264_mf`.
4. Run `rewind.exe`. The tray icon indicates that Rewind is running; open the clip window with `Alt+Z`. Capture alone does not require the mpv or FFmpeg downloads.

Use an up-to-date **Windows 11 x64** system and GPU drivers that expose a hardware H.264 encoder through Windows Media Foundation. NVIDIA was used for release testing; AMD capture is supported by the same encoder selection path but has not been hardware-verified for this release. No macOS, Linux, ARM64, or Windows 10 release is provided.

## Record, review, and export

| Default shortcut | Action |
| --- | --- |
| `Alt+F10` | Save the last 60 seconds as a replay |
| `Alt+F9` | Start or stop a recording |
| `Alt+Z` | Open the clip window |
| `F` or `F11` | Toggle fullscreen in the viewer |
| `I` / `O` | Set the start / end of the selection |

Drag the ruler to scrub. Drag across a waveform to select a range, drag its edges to adjust it, or right-click the timeline to clear it. Each track has a mute toggle and volume control. **Export** writes a trimmed, mixed MP4 next to the original without changing the original file.

Settings lets you pick the capture monitor and clip folder, change replay length, frame rate and bitrate, record new shortcuts, and adjust the window's translucency. Capture starts with a 60-second buffer at 60 FPS and a 60 Mbps target bitrate. Start with Windows is enabled by default; turn it off in Settings if you prefer to launch manually. Changing capture settings clears the in-memory replay.

## Audio and privacy

The original MP4 includes a full mix plus separate **Game**, **Voice chat**, **Microphone**, and **Other** tracks. Set each source to **Automatic**, **Off**, or an explicit device. An output captures everything played through that device; an input captures what that device hears. Set the microphone to **Off** if you do not want it in saved clips.

Rewind captures an entire selected screen, including any windows or notifications displayed on it. The rolling replay stays in memory until you save it. Clips go to `Videos\Rewind` by default and settings and logs live in `%APPDATA%\rewind`. Uploading is optional and disabled by default: to enable the Share button, enter your own HTTPS [Fireshare](https://github.com/ShaneIsrael/fireshare) server and upload token, then choose **Share** on a clip.

## How it works

Windows Graphics Capture feeds D3D11 and a Media Foundation hardware H.264 encoder. Rewind buffers compressed packets rather than raw frames and captures audio through WASAPI. The clip viewer runs separately from the tray recorder, so closing it leaves capture running. Actual CPU and memory use vary with screen activity, video settings, and hardware.

## Build from source

On Windows, install stable Rust with the MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++**. From the repository root:

```powershell
cargo build --locked --release --bin rewind
cargo test --locked
```

The executable is `target\release\rewind.exe`. Place the viewer dependencies beside it as described above. Integration tests need `ffmpeg` (with `libx264`) and `ffprobe` on `PATH`.

If a hotkey does not work, check for conflicts with OBS or another overlay and record a different shortcut in Settings. For capture or save failures, check `%APPDATA%\rewind\rewind.log` before reporting an issue. Remove private paths or other personal details from logs you post publicly.

The source is public; no open-source license has been selected for Rewind. The separately downloaded tools have their own licenses.

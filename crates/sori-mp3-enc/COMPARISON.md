# Pure-Rust MP3 encoders vs LAME — objective comparison (T-178, 2026-12-04)

*English first, Korean below. Objective metrics only — **this is not a listening test.***

Measured in the sori development repository (measurement T-178) and copied here as
published. For the other encoders only their run results, crates.io metadata and READMEs
are used — their source code was not read, so properties that would need it say "not
checked".

## What was measured

| | sori-mp3-enc | LAME | rusty_mp3 | shine-rs |
|---|---|---|---|---|
| Version | 0.3.0 (crates.io), run through the `sori` CLI, default build | 3.100 (Ubuntu package `lame 3.100-6build1`) | 1.2.2 (crates.io) | 0.1.6 (crates.io) |
| How it was run | `sori encode in.wav out.mp3 --bitrate N` / `-V 2` / `--abr 160` | `lame -b N --cbr` / `-V 2` / `--abr 160` | small wrapper on the public API (`Mp3EncoderConfig { bitrate_kbps, vbr_quality }`) | small wrapper on the public API (`Mp3Encoder`, joint stereo) |

- **Items**: 24 public, freely licensed excerpts (CC0 / CC BY): 11 from ODAQ (Torcoli et al. 2024, Zenodo 10405774), 4 a cappella voices from vocadito (Zenodo 5578807), 9 OpenGameArt tracks (rock, metal, piano, violin, electronic). 10–30 s each, 20 of them 48 kHz stereo, 4 of them 44.1 kHz mono. Every encoder got the **same 16-bit PCM WAV** (the `sori` CLI reads 16-bit WAV only) and was scored against that same file. The corpus lists, licences and download scripts live in the development repository.
- **Metrics**: 2f (MUSHRA-scale 0–100, Kastner & Herre 2019) and ViSQOL v3 audio mode (1–5), both from **sori-metrics** (Rust re-implementations, DOI [10.5281/zenodo.24372315](https://doi.org/10.5281/zenodo.24372315)). Decode with ffmpeg 6.1.1, the same lag search for every encoder, both signals resampled to 48 kHz before scoring.
- **Differences** are paired per item, d = sori − other, mean with a t 95 % interval. "Higher / lower" below only means the interval excludes 0.
- **Machine**: cloud container, 2 vCPU Intel Xeon @ 2.10 GHz, Linux 6.18, Rust 1.97.0. Speed = wall time of one command (read WAV + encode + write MP3), median of 5 runs, one process at a time.

## Quality (24 public items, mean)

| Setting | Encoder | kbps | 2f | ViSQOL | d 2f vs sori [95 %] | d ViSQOL [95 %] |
|---|---|---:|---:|---:|---|---|
| CBR 128 | **sori** | 128.6 | 91.3 | 4.31 | | |
| | LAME | 128.6 | 91.5 | 4.40 | −0.3 [−2.6, +2.1] | **−0.09** [−0.16, −0.02] |
| | rusty_mp3 | 128.5 | 80.5 | 4.24 | **+10.8** [+6.7, +14.9] | +0.07 [−0.06, +0.21] |
| | shine-rs | 128.1 | 52.9 | 4.07 | **+38.4** [+35.7, +41.1] | **+0.25** [+0.09, +0.41] |
| CBR 192 | **sori** | 192.9 | 99.2 | 4.55 | | |
| | LAME | 192.9 | 100.0 | 4.57 | −0.8 [−2.0, +0.4] | −0.02 [−0.06, +0.02] |
| | rusty_mp3 | 192.8 | 93.2 | 4.55 | **+6.0** [+2.2, +9.7] | −0.00 [−0.06, +0.05] |
| | shine-rs | 192.1 | 58.8 | 4.47 | **+40.4** [+37.4, +43.3] | **+0.08** [+0.01, +0.15] |
| CBR 320 | **sori** | 321.5 | 99.8 | 4.61 | | |
| | LAME | 321.5 | 100.0 | 4.69 | −0.2 [−0.5, +0.2] | **−0.08** [−0.11, −0.04] |
| | rusty_mp3 | 321.4 | 96.5 | 4.70 | +3.3 [−0.1, +6.8] | **−0.09** [−0.13, −0.05] |
| | shine-rs | 320.2 | 62.9 | 4.66 | **+37.0** [+34.8, +39.2] | **−0.05** [−0.09, −0.01] |
| VBR `-V 2` | **sori** | 162.8 | 98.4 | 4.42 | | |
| | LAME | 162.5 | 100.0 | 4.52 | **−1.6** [−3.0, −0.2] | **−0.11** [−0.17, −0.04] |
| | rusty_mp3 (q 2.0) | 192.6 | 93.2 | 4.55 | **+5.2** [+1.5, +8.8] | **−0.14** [−0.24, −0.04] |
| ABR 160 | **sori** | 159.2 | 98.3 | 4.48 | | |
| | LAME | 156.5 | 97.9 | 4.47 | +0.5 [−1.2, +2.1] | +0.01 [−0.04, +0.06] |

Notes: LAME reaches the 2f ceiling (100) on every item at 192 and 320 kbps and at V2, so 2f cannot rank the encoders there — ViSQOL can. rusty_mp3 1.2.2's VBR at q 2.0 came out at about 192 kbps with nearly constant frame sizes, so its VBR row is 18 % larger than sori's and LAME's. shine-rs and rusty_mp3 have no ABR mode.

## Speed and memory (same machine)

Long file = the 20 public 48 kHz stereo items back to back (242 s). × real time = audio seconds ÷ wall seconds.

| Setting | sori | LAME | rusty_mp3 | shine-rs |
|---|---:|---:|---:|---:|
| CBR 128 | 56× | 54× | 80× | 83× |
| CBR 192 | 74× | 55× | 79× | 77× |
| CBR 320 | 65× | 50× | 66× | 73× |
| VBR V2 | 81× | 61× | 77× | — |
| ABR 160 | 93× | 51× | — | — |
| Peak RSS, long file | 145–155 MiB | 6.5 MiB | 103–111 MiB* | 51–56 MiB* |

\* The rusty_mp3 and shine-rs wrappers read the whole WAV into memory first (as the `sori` CLI does), so their RSS is mostly the wrapper's buffer, not the library's. LAME streams.

## Other properties

| | sori-mp3-enc | LAME | rusty_mp3 | shine-rs |
|---|---|---|---|---|
| Language | Rust | C | Rust | Rust |
| `unsafe` | 0 — `#![forbid(unsafe_code)]` in core, enc, dec | n/a (C) | not checked (its README mentions explicit SIMD kernels with safe scalar references) | not checked |
| C dependencies | none (0 dependencies) | is C | none (0 dependencies) | none (lazy_static, log, thiserror) |
| `no_std` | yes (`no_std` + `alloc`) | n/a | not checked | not checked |
| wasm32 | encoder 209 911 B (project's own build, E-83) — not rebuilt here | not measured | README says it builds for every target; not measured here | not measured |
| Licence | GPL-3.0-only or commercial (decoder/core: MIT OR Apache-2.0) | LGPL-2.0 | Apache-2.0 | LGPL-2.0 |
| Modes | CBR, VBR V0–V9, ABR | CBR, VBR, ABR | CBR, VBR (quality index) | CBR |
| Stream rates | 32/44.1/48 and 16/22.05/24 kHz; 8–12 kHz input is resampled up (no MPEG-2.5 output); 96 kHz input resampled to 48 kHz | all nine; 96 kHz → 48 kHz | all nine; 96 kHz input rejected | all nine; 96 kHz input rejected |
| Input (CLI / API) | CLI: 16-bit WAV only; API: `f32`/`i16` | 16/24-bit/float WAV | API: `f32`/`i16`/bytes | API: `i16` |
| Gapless tag (decoded length = input) | yes, 44/44 | yes, 44/44 | yes, 44/44 | no (≈ 1057 samples of delay) |

wasm32 could not be built in this container (the wasm32 standard library download is blocked), so no new wasm sizes are given.

---

# 순수 Rust MP3 인코더와 LAME 비교 — 객관 지표 (T-178, 2026-12-04)

*객관 지표 기준이다 — **청취 시험이 아니다.***

- 대상: sori-mp3-enc **0.3.0**(`sori` CLI 기본 빌드), LAME **3.100**(우분투 패키지), rusty_mp3 **1.2.2**, shine-rs **0.1.6**(둘 다 crates.io, 공개 API만 쓰는 작은 래퍼).
- 곡: 공개 24항목(CC0·CC BY — ODAQ 11, vocadito 4, OpenGameArt 9). 모든 인코더에 **같은 16비트 WAV**를 주고 그 파일과 비교했다.
- 지표: 2f(0–100)·ViSQOL v3(1–5), **sori-metrics**(DOI 10.5281/zenodo.24372315). 차이는 항목별 짝 d = sori − 상대, 평균과 t 95 % 구간. '높다/낮다'는 구간이 0을 빼는 경우만.
- 기계: 클라우드 컨테이너 2 vCPU Xeon 2.10 GHz, Rust 1.97.0. 속도는 명령 한 번(읽기+인코딩+쓰기)의 벽시계 5회 중앙.

| 설정 | sori 2f / ViSQOL | LAME | rusty_mp3 | shine-rs |
|---|---|---|---|---|
| CBR 128 | 91.3 / 4.31 | 91.5 / 4.40 (d 2f −0.3, 구간 0 포함; d ViSQOL **−0.09**) | 80.5 / 4.24 (d 2f **+10.8**) | 52.9 / 4.07 (d 2f **+38.4**) |
| CBR 192 | 99.2 / 4.55 | 100.0 / 4.57 (둘 다 구간 0 포함) | 93.2 / 4.55 (d 2f **+6.0**) | 58.8 / 4.47 (d 2f **+40.4**) |
| CBR 320 | 99.8 / 4.61 | 100.0 / 4.69 (d ViSQOL **−0.08**) | 96.5 / 4.70 (d ViSQOL **−0.09**) | 62.9 / 4.66 (d 2f **+37.0**, d ViSQOL **−0.05**) |
| VBR V2 | 98.4 / 4.42 (162.8 kbps) | 100.0 / 4.52 (162.5 kbps; d 2f **−1.6**, d ViSQOL **−0.11**) | 93.2 / 4.55 (192.6 kbps) | — |
| ABR 160 | 98.3 / 4.48 | 97.9 / 4.47 (구간 0 포함) | — | — |

속도(242 s 긴 파일, ×실시간): CBR 128 sori 56 · LAME 54 · rusty 80 · shine 83. 최대 메모리: sori CLI 145 MiB(파일 통째 읽기), LAME 6.5 MiB. 정성 칸(unsafe·C 의존·no_std·라이선스·지원 율)은 위 영어 표와 같다 — 다른 크레이트는 소스를 읽지 않아 unsafe·no_std는 '확인 안 함'.

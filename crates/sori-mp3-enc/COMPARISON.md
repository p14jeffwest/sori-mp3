# Pure-Rust MP3 encoders vs LAME — objective comparison (T-208, 2026-12-30)

*English first, Korean below. Objective metrics only — **this is not a listening test.***

Measured in the sori development repository (measurement T-208; the other
encoders gave the same files and scores as in T-178, 2026-12-04) and copied here. For the
other encoders only their run results, crates.io metadata and READMEs are used — their
source code was not read, so properties that would need it say "not checked".

## What was measured

| | sori-mp3-enc | LAME | rusty_mp3 | shine-rs |
|---|---|---|---|---|
| Version | 0.3.1 (built from its development source), run through the `sori` CLI, default build | 3.100 (Ubuntu package `lame 3.100-6build1`) | 1.2.2 (crates.io) | 0.1.6 (crates.io) |
| How it was run | `sori encode in.wav out.mp3 --bitrate N` / `-V 2` / `--abr 160` | `lame -b N --cbr` / `-V 2` / `--abr 160` | small wrapper on the public API (`Mp3EncoderConfig { bitrate_kbps, vbr_quality }`) | small wrapper on the public API (`Mp3Encoder`, joint stereo) |

- **Items**: 24 public, freely licensed excerpts (CC0 / CC BY): 11 from ODAQ (Torcoli et al. 2024, Zenodo 10405774), 4 a cappella voices from vocadito (Zenodo 5578807), 9 OpenGameArt tracks (rock, metal, piano, violin, electronic). 10–30 s each, 20 of them 48 kHz stereo, 4 of them 44.1 kHz mono. Every encoder got the **same 16-bit PCM WAV** (the `sori` CLI reads 16-bit WAV only) and was scored against that same file. The corpus lists, licences and download scripts live in the development repository.
- **Metrics**: 2f (MUSHRA-scale 0–100, Kastner & Herre 2019) and ViSQOL v3 audio mode (1–5), both from **sori-metrics** (Rust re-implementations, DOI [10.5281/zenodo.24372315](https://doi.org/10.5281/zenodo.24372315)). Decode with ffmpeg 6.1.1, the same lag search for every encoder, both signals resampled to 48 kHz before scoring.
- **These items were also used during development.** Two other sets, CBR 320, sori − LAME on the mono mix: 110 items the encoder was tuned on, ViSQOL +0.001 [−0.003, +0.005] and 2f −0.13 [−0.29, +0.04]; 27 excerpts kept out of development, −0.003 [−0.009, +0.004] and −0.01 [−0.03, +0.01] — all within the set margins of 0.012 (ViSQOL) and 0.5 (2f). On the 27, scored separately, LAME is higher on the left (0.012 [0.002, 0.023]) and right (0.015 [0.003, 0.027]) channels.
- **Differences** are paired per item, d = sori − other, mean with a t 95 % interval. "Higher / lower" below only means the interval excludes 0.
- **Machine**: cloud containers with 2 vCPU Intel Xeon (2.30 GHz for 0.3.1; 2.10 GHz, Linux 6.18, Rust 1.97.0 for the 0.3.0 speed table). Speed = wall time of one command (read WAV + encode + write MP3), median of 5 runs, one process at a time.

## Quality (24 public items, mean)

| Setting | Encoder | kbps | 2f | ViSQOL | d 2f vs sori [95 %] | d ViSQOL [95 %] |
|---|---|---:|---:|---:|---|---|
| CBR 128 | **sori** | 128.6 | 91.9 | 4.39 | | |
| | LAME | 128.6 | 91.5 | 4.40 | +0.4 [−2.1, +2.9] | −0.02 [−0.06, +0.02] |
| | rusty_mp3 | 128.5 | 80.5 | 4.24 | **+11.5** [+7.3, +15.6] | +0.15 [−0.01, +0.30] |
| | shine-rs | 128.1 | 52.9 | 4.07 | **+39.0** [+36.3, +41.8] | **+0.32** [+0.14, +0.50] |
| CBR 192 | **sori** | 192.9 | 98.9 | 4.57 | | |
| | LAME | 192.9 | 100.0 | 4.57 | −1.1 [−2.5, +0.3] | +0.00 [−0.04, +0.05] |
| | rusty_mp3 | 192.8 | 93.2 | 4.55 | **+5.7** [+2.1, +9.3] | +0.02 [−0.03, +0.07] |
| | shine-rs | 192.1 | 58.8 | 4.47 | **+40.1** [+37.1, +43.1] | **+0.10** [+0.04, +0.17] |
| CBR 320 | **sori** | 321.5 | 99.4 | 4.68 | | |
| | LAME | 321.5 | 100.0 | 4.69 | −0.6 [−1.5, +0.2] | −0.00 [−0.01, +0.01] |
| | rusty_mp3 | 321.4 | 96.5 | 4.70 | +2.8 [−0.5, +6.2] | −0.02 [−0.03, +0.00] |
| | shine-rs | 320.2 | 62.9 | 4.66 | **+36.5** [+34.2, +38.8] | +0.02 [−0.01, +0.06] |
| VBR `-V 2` | **sori** | 167.6 | 99.9 | 4.51 | | |
| | LAME | 162.5 | 100.0 | 4.52 | −0.1 [−0.4, +0.1] | −0.01 [−0.05, +0.02] |
| | rusty_mp3 (q 2.0) | 192.6 | 93.2 | 4.55 | **+6.7** [+2.4, +10.9] | −0.04 [−0.13, +0.04] |
| ABR 160 | **sori** | 159.1 | 98.5 | 4.49 | | |
| | LAME | 156.5 | 97.9 | 4.47 | +0.6 [−1.1, +2.3] | +0.01 [−0.04, +0.06] |

Notes: LAME reaches the 2f ceiling (100) on every item at 192 and 320 kbps and at V2, so on 2f no encoder can score above it there. At 320 kbps sori reaches it on 21 of 24 items; the other three score 92.6, 93.5 and 98.4. rusty_mp3 1.2.2's VBR at q 2.0 came out at about 192 kbps with nearly constant frame sizes, so its files are 15 % larger than sori's and 19 % larger than LAME's; sori's are 3 % larger than LAME's. shine-rs and rusty_mp3 have no ABR mode.

## Speed and memory

sori-mp3-enc 0.3.1 against LAME (2.30 GHz machine, long file as below): CBR 128 sori 84×, LAME 80×; CBR 320 sori 98×, LAME 76×; peak RSS 144–155 MiB and 6.5 MiB. The table below is the earlier measurement with **sori-mp3-enc 0.3.0** (T-178, 2026-12-04, 2.10 GHz machine, all four on it); the two are not comparable with each other.

Long file = the 20 public 48 kHz stereo items back to back (242 s). × real time = audio seconds ÷ wall seconds.

| Setting | sori 0.3.0 | LAME | rusty_mp3 | shine-rs |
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
| wasm32 | encoder 237 408 B (project's own build, 2026-12-30) | not measured | README says it builds for every target; not measured here | not measured |
| Licence | GPL-3.0-only or commercial (decoder/core: MIT OR Apache-2.0) | LGPL-2.0 | Apache-2.0 | LGPL-2.0 |
| Modes | CBR, VBR V0–V9, ABR | CBR, VBR, ABR | CBR, VBR (quality index) | CBR |
| Stream rates | 32/44.1/48 and 16/22.05/24 kHz; 8–12 kHz input is resampled up (no MPEG-2.5 output); 96 kHz input resampled to 48 kHz | all nine; 96 kHz → 48 kHz | all nine; 96 kHz input rejected | all nine; 96 kHz input rejected |
| Input (CLI / API) | CLI: 16-bit WAV only; API: `f32`/`i16` | 16/24-bit/float WAV | API: `f32`/`i16`/bytes | API: `i16` |
| Gapless tag (decoded length = input) | yes, 44/44 | yes, 44/44 | yes, 44/44 | no (≈ 1057 samples of delay) |

---

# 순수 Rust MP3 인코더와 LAME 비교 — 객관 지표 (T-208, 2026-12-30)

*객관 지표 기준이다 — **청취 시험이 아니다.***

- 대상: sori-mp3-enc **0.3.1**(개발 소스에서 빌드, `sori` CLI 기본 빌드), LAME **3.100**(우분투 패키지), rusty_mp3 **1.2.2**, shine-rs **0.1.6**(둘 다 crates.io, 공개 API만 쓰는 작은 래퍼).
- 곡: 공개 24항목(CC0·CC BY — ODAQ 11, vocadito 4, OpenGameArt 9). 모든 인코더에 **같은 16비트 WAV**를 주고 그 파일과 비교했다.
- 이 24항목은 개발 중에도 썼다. 다른 두 세트의 CBR 320 sori − LAME(모노로 섞은 신호)은 조정에 쓴 110곡에서 ViSQOL +0.001 [−0.003, +0.005]·2f −0.13 [−0.29, +0.04], 개발에 쓰지 않은 27곡에서 −0.003 [−0.009, +0.004]·−0.01 [−0.03, +0.01]로 모두 정해 둔 한계(ViSQOL 0.012, 2f 0.5점) 안이다. 27곡에서 채널을 따로 재면 왼쪽(0.012 [0.002, 0.023])과 오른쪽(0.015 [0.003, 0.027]) 모두 LAME이 높다.
- 지표: 2f(0–100)·ViSQOL v3(1–5), **sori-metrics**(DOI 10.5281/zenodo.24372315). 차이는 항목별 짝 d = sori − 상대, 평균과 t 95 % 구간. '높다/낮다'는 구간이 0을 빼는 경우만.
- 기계: 클라우드 컨테이너 2 vCPU Xeon(0.3.1은 2.30 GHz, 0.3.0 속도 표는 2.10 GHz). 속도는 명령 한 번(읽기+인코딩+쓰기)의 벽시계 5회 중앙.

| 설정 | sori 2f / ViSQOL | LAME | rusty_mp3 | shine-rs |
|---|---|---|---|---|
| CBR 128 | 91.9 / 4.39 | 91.5 / 4.40 (둘 다 구간 0 포함) | 80.5 / 4.24 (d 2f **+11.5**) | 52.9 / 4.07 (d 2f **+39.0**, d ViSQOL **+0.32**) |
| CBR 192 | 98.9 / 4.57 | 100.0 / 4.57 (둘 다 구간 0 포함) | 93.2 / 4.55 (d 2f **+5.7**) | 58.8 / 4.47 (d 2f **+40.1**, d ViSQOL **+0.10**) |
| CBR 320 | 99.4 / 4.68 | 100.0 / 4.69 (둘 다 구간 0 포함) | 96.5 / 4.70 (둘 다 구간 0 포함) | 62.9 / 4.66 (d 2f **+36.5**) |
| VBR V2 | 99.9 / 4.51 (167.6 kbps) | 100.0 / 4.52 (162.5 kbps, 둘 다 구간 0 포함) | 93.2 / 4.55 (192.6 kbps, d 2f **+6.7**) | — |
| ABR 160 | 98.5 / 4.49 | 97.9 / 4.47 (둘 다 구간 0 포함) | — | — |

CBR 320에서 LAME은 24곡 모두 2f 만점(100)이고 sori는 21곡이 만점이며, 나머지 세 곡은 92.6·93.5·98.4점이다. V2는 sori 파일이 LAME보다 3 % 크다.

속도(242 s 긴 파일, ×실시간): 0.3.1은 CBR 128 sori 84 · LAME 80, CBR 320 sori 98 · LAME 76. 네 인코더를 함께 잰 것은 0.3.0 때이며(다른 기계, 서로 견줄 수 없음) CBR 128 sori 56 · LAME 54 · rusty 80 · shine 83. 최대 메모리: sori CLI 144–155 MiB(파일 통째 읽기), LAME 6.5 MiB. 정성 칸(unsafe·C 의존·no_std·라이선스·지원 율)은 위 영어 표와 같다 — 다른 크레이트는 소스를 읽지 않아 unsafe·no_std는 '확인 안 함'.

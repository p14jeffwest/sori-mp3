# sori-mp3-enc 변경 기록

라이선스: GPL-3.0-only 또는 상용(D-0438, `COMMERCIAL.md`) — 0.3.0이 첫 공개판(E-84; 그 전에는 비공개, D-0030·D-0031). 0.1 전까지 버전 번호는 워크스페이스 0.0.x, 0.1.0부터 enc 따로. D-0390 Q7: 0.1에서 **사용자 겉면만 굳히고, 출력 바이트는 minor마다 음질 개선으로 바뀔 수 있다**(같은 버전 안에서는 결정적, D-0012).

## 0.3.0 — 2026-11-28 (E-83, D-0437)

### 바뀜 — VBR V4 = 1패스 G-k + C68 고역 유지 (출력 바이트 변경 → minor)
- `Quality::Vbr(4)`·CLI `-V 4`: T-155 행(L −3743) 위에 **1패스 G-k**(곡이 지금까지 쓴 비트율의 누적 평균 → 그 곡의 전역 잡음 목표 오프셋, β 1000·k̄ 115.91 kbps·n₀ 32·c 3840)와 **C68**(성긴 곡 — 밴드 고름 z ≥ −0.3 — 의 8 kHz 위 long 마스크 2^(−1024/1024))을 묶고 L′ −3933. T-177 Ⓖ(`--vbr-gk 1000:115.91:32:3840 --vbr-el 0:0:0:1024:8000:-0.3 --vbr-l v4:-3933`)와 같은 바이트.
- 이유(T-177, 16/16 통과): 크기를 맞춘 비교에서 LAME −V 4 동급(d_cal 공개 −1.07 / 44 −0.50 — 전 −1.18 / −0.46), 곡별 크기 흩어짐 1.47 → 1.27(LAME 대비), 같은 V 2f 공개 +0.97·44 +0.57, 곁 지표 셋 다 좋은 쪽.
- **어디서 통계를 보나**: `encode`·`encode_i16`·`encode_with_progress`·`encode_source`는 입력 전체(통계 패스 하나 — 진행률에 들어감, 출력 패스는 ½부터). 조각 길(`Encoder::from_settings`·`from_settings_with_tag`)은 **앞 10 s**를 붙잡아 두고 정한 뒤 부호화한다 — 10 s 이하 곡은 `encode`와 같은 바이트, 넘는 곡은 앞 10 s와 전체의 판정이 갈리면 다르다(공개 24 + 새 10에서 갈린 곡 0). 앞보기 메모리 ≤ 10 × 입력 표본율 × 채널 `f32`(44.1 kHz 스테레오 3.5 MB), 첫 프레임은 10 s 입력 뒤.
- `lab`: `Overrides::no_vbr_v4_gk`(끔 = 0.2.0 V4 바이트), `GkTilt`·`GK_DL_MAX`·`GK_V4`·`GK_V4_L_PRIME`·`FeatAcc`·`V4_EL`·`V4_LOOK_S`가 기본 빌드에도. 실험 `set_vbr_gk`·`set_vbr_hf_keep`을 부르면 그 갈래가 C68을 맡는다(기본 앞보기는 물러남 — E-83 전과 같은 뜻).
- 바뀌지 않은 것: V0–V3·V5–V9·CBR·ABR·프리셋 셋의 바이트(공개 24 × 26칸 CLI 지문 같음), MPEG-2/2.5(LSF) V4, 겉면 이름.
- 비용: 네이티브 통계 패스 ≈ 부호화 시간의 8–9 %(공개 24 331 s를 0.19 s), enc wasm(size-probe) 202 201 → 209 911 B(**D-0013 상한 204 800 B 넘음** — STATUS-enc 결정 요청).
- 0.2.1(E-86, ABR 앞 무음 고침)을 담는다.

## 0.2.1 — 2026-11-29 (E-86, D-0440)

### 고침 — ABR이 앞 무음 뒤 32~60 kbps로 무너지던 것
- 증상: 곡 앞이 디지털 무음(또는 아주 작은 소리)이면 ABR(96~256, `Standard`·`Small` 포함)이 무음 길이에 따라 들쭉날쭉하게 목표의 1/4 근처로 떨어지고 소리가 거의 사라짐(−50 dB 안팎). CBR·VBR은 해당 없음.
- 원인: λ₀(`L_0`) 창이 무음 프레임까지 세어, 무음이 창보다 길면 `L_0`이 소리가 시작하는 프레임 하나의 표본만으로 정해졌다. 그 프레임 첫 그래뉼의 마스크는 앞 무음을 기억해 `gg0 = 0`이 되므로 표본 `L_eq = 384·gg`가 수만 단위 높았고, 그 뒤 모든 프레임이 `L_min`에서도 가장 작은 칸에 들어가 '비활성' → 적분기가 한 번도 움직이지 않음.
- 고침(상태 처리만, 처방 상수 그대로): λ₀ 창은 **표본을 낸 CBR 프레임만** 센다. 표본이 없는(무음) λ₀ 프레임은 `i_cbr`에 묶지 않고 쓴 만큼 담는 가장 작은 칸으로(VBR 프레임처럼) — 앞 무음·전부 무음 입력이 목표 비트율로 채워지지 않음.
- 바이트: λ₀ 창(앞 4·8 프레임) 안에 무음 프레임이 있는 ABR 입력만 바뀜. 앞 무음 없는 입력 270개 조합(율 3 × 채널 2 × 꼴 5 × ABR 7 + CBR 128·V2)은 0.2.0과 같은 바이트. CBR·VBR·`HighQuality`는 그대로.
- 시험 `src/e86_tests.rs`: 율 32/44.1/48 × 모노/스테레오 × ABR 96…256 × 앞 무음 16가지(프레임 경계 ±1 표본) × (디지털 0 | −100 dBFS) → 무음 아닌 프레임 평균 ≥ 목표 85 %, 디코드 음량 ±1 dB; 가운데·끝·전부 무음, `Standard`·`Small`·`encode_with_progress`·`encode_i16`·조각 길.

## 0.2.0 — 2026-11-22 (E-80, D-0417)

### 바뀜 — '표준' 프리셋 = ABR 160 (겉면 동작 변경 → minor)
- `Quality::Standard`: VBR V2 → **ABR 160 kbit/s**(= `Quality::Abr(160)` 바이트). 3분 30초 ≈ 4.2 MB(전 4.3 MB). 이유: 크기를 맞춘 비교에서 V2는 LAME보다 2f −2.16 [−3.85, −0.46](T-174), ABR 160은 LAME 동급(공개 24 +0.56 [−1.07, +2.18]·비공개 −0.24 [−2.41, +1.93], T-157 — CI가 0을 걸침), 평균 159.6 kbps ≈ LAME V2 162.1(T-174).
- CLI `--preset standard`도 ABR 160. 옛 바이트는 `-V 2`(CLI)·`Quality::Vbr(2)`(겉면).
- 바뀌지 않은 것: 인코더 처방·다른 모든 설정의 바이트(`HighQuality` V1 2패스·`Small` ABR 128·`COMPATIBLE` CBR 192·`Cbr`·`Abr`·`Vbr`), 겉면 이름.

## 0.1.0 뒤 (0.2.0에 들어감)

### 더함 — 조각 길 태그, 다시 읽을 수 있는 입력 (E-77, D-0408)
- `Encoder::from_settings_with_tag`: `Settings::gapless_tag`가 켜져 있으면 조각 길도 첫 출력에 태그 자리를 둔다. `Encoder::finish_with_tag` → `Finished { written, tag }` — `tag`를 출력 첫 바이트에 덮어쓰면 1패스 설정(고음질 밖 전부)에서 `encode`와 같은 바이트. 붙이는 쪽은 지연·padding을 몰라도 된다.
- `encode_source`·`encode_source_to`: `PcmReader`(`frames`·`read(at, out)`, 표본 `f32` 또는 `i16` — `PcmSample`)로 같은 입력을 두 번 읽어 고음질 2패스·완전한 태그. 출력 = `encode_with_progress`(같은 바이트, 같은 진행률). `encode_source_to`는 출력을 조각으로 넘기고 마지막에 `Finished::tag`(덮어쓸 바이트)를 준다 — 입력·출력을 들지 않음(30분 곡 네이티브 3.3 MiB, wasm 1.3 MiB). `PcmSlice`(메모리 위 PCM). 오류 `SourceError<E>`(`Encode`·`Read(E)`·`TooLong`, `kind()` — `Read`는 `Internal`).
- 바뀌지 않은 것: 모든 기존 길의 출력·기본값(`Encoder::from_settings`는 여전히 태그 없음 — D-0390 Q4), 0.1.0 겉면 이름.

## 0.1.0 — 2026-11-21 (E-76, D-0404 — API 이행 E-d)

**출력 바이트는 그 전과 같다**(D-0392 동결 — 경로·이름 정리만). 0.1.x 안에서 아래 '굳힌 범위'는 파괴하지 않는다(API.md §5.2). 출력 바이트는 같은 버전 안에서 결정적이고(D-0012), minor(0.1 → 0.2)마다 음질 개선으로 바뀔 수 있다. `publish = false` 그대로(라이선스 미정 — D-0072).

### 굳힌 범위 (semver 안)
- 함수 `encode`·`encode_i16`·`encode_with_progress`, 타입 `Settings`(non_exhaustive, `new`·`with_output_rate`·`with_gapless_tag`·`stream_sample_rate`)·`Quality`(+`COMPATIBLE`)·`OutputRate`·`Encoder`(`from_settings`·`push`·`push_i16`·`drain_into`·`finish`·`stats`·`limits`)·`EncoderLimits`·`EncoderStats`(필드 추가만)·`EncodeError`·`ErrorKind`(`EncodeError::kind`)·`Version`·`ENC_DELAY`, 기능 `resample`·`std`.
- **굳히지 않음**: `lab` 모듈 전부(실험·측정용 — 예고 없이 바뀜), 기능 `experiments`·`reference`.

### 지움 (파괴적)
- 루트의 숨김 재노출(`#[doc(hidden)] pub use lab::*`)과 루트 숨김 모듈 `bandwidth`·`blocks`·`psy`·`xform`: 겉면 밖 항목은 `sori_mp3_enc::lab::…`로만 닿는다(`lab::encode_to_vec`·`lab::EncoderConfig`·`lab::psy::Psy` …). rustdoc 루트 = 겉면 13항목 + `lab`.
- 기능 이름 `s72`·`s72-root4`·`s72-lines`·`s72-dct`(E-64부터 아무것도 안 하던 빈 별칭).
- `Preset::Best`(늘 `Unsupported`)·`Feature::PresetBest` **제거**(D-0407; 동반 `test/E-76-compat`이 퍼저 갈래를 뺌). `lab` 안 항목이라 semver와 무관.

### 바뀜
- 버전 0.0.x → 0.1.0(enc만 — `Cargo.toml`에 따로 적음, 다른 크레이트는 워크스페이스 판 그대로).
- `sori encode`(CLI)·enc 자신의 시험·예제가 겉면 밖 항목을 `lab::` 경로로 씀. CLI 옵션·바이트 그대로.
- 문서: 비공개 항목·실험 빌드 전용 항목을 가리키던 문서 링크 40곳을 글자로(rustdoc `-D warnings` 통과).

## 0.1.0 전 (워크스페이스 0.0.x)

### 옮김 — `lab` 모듈 E-c (E-74, D-0398)
- 겉면(`Settings`·`Quality`·`OutputRate`·`encode*`·`Encoder`·`EncodeError`/`ErrorKind`) 밖 항목의 정식 경로가 `sori_mp3_enc::lab`(실험·측정용, semver 밖): `EncoderConfig`·`Overrides`·노브 타입·`Feature`·`RateMode`·`RateSelect`·`encode_to_vec`·내부 상수 등. 루트의 옛 경로는 `#[doc(hidden)]`으로 남음(E-d에서 제거).
- 모듈 `attack`·`outer`는 크레이트 안으로 닫음. `bandwidth`·`blocks`·`psy`·`xform`은 `lab`으로 다시 내보내고 루트에서는 숨김.
- 바뀌지 않은 것: 모든 출력 바이트, 루트 경로로 쓰는 코드(다른 크레이트 변경 0).

### 바뀜 — CBR 128 스테레오 기본 바이트 (E-73, D-0396)
- CBR 128(MPEG-1 44.1/48 kHz 스테레오, `Preset::Normal`, 표의 M/S 결정)에 M/S 상관 규칙 `x:20:10` + 어택 가드 `short,trans,near` + 확산 가드 `sfm ≥ 0.139`(T-171 Ⓕ). 켜는 조건은 `CBR_MS_CORR` 표 한 곳.
- 끄는 길 `Overrides::no_cbr_ms_corr`(두 빌드) = 이전 CBR 128 바이트. 다른 율·ABR·VBR·모노·강제 L/R·명시한 `ms_stereo` 바이트는 그대로.
### 바뀜 — 겉면 `OutputRate::Auto`의 비 MPEG-1 율, CLI 겉면 갈아타기 E-b (E-72, D-0394 ④·D-0395 ④)
- `OutputRate::Auto`: 입력 율이 32/44.1/48 kHz가 아니면 **가까운 MPEG-1 율 계열로 리샘플해 부호화**한다 — 11.025 kHz 계열(11.025·22.05·88.2·176.4 kHz …) → 44.1 kHz 계열, 그 밖(8·16·24·64·96·192 kHz …) → 48 kHz 계열, 스트림 율은 44.1/48 kHz 입력에서 `Auto`가 고를 율(고팡 예제 E-69 정책과 같은 바이트). 전에는 96·88.2·8–12 kHz가 `InvalidSampleRate`, 16/22.05/24 kHz는 MPEG-2 그대로였다(`OutputRate::Keep`이 옛 길). 리샘플러 범위 밖(4 kHz 아래·384 kHz 위·비 12배 초과)은 `InvalidSampleRate`(→ `InvalidInput`).
- `resample` 기능을 끈 빌드: 16/22.05/24 kHz는 전처럼 MPEG-2, 그 밖 비 MPEG-1 율은 `InvalidSampleRate`(→ `InvalidInput`; 전에는 96 kHz 등이 `Unsupported(Resample)` → `Internal`).
- 바뀌지 않은 것: 32/44.1/48 kHz 입력의 겉면 바이트(E-71 `e71_same` 288/288), `encode_to_vec`·`EncoderConfig`의 모든 바이트(`RateSelect::Auto`는 그대로).
- `sori encode`(CLI)가 겉면(`Settings`·`Quality`)을 거친다. 새 옵션 `--preset hq|standard|small`(V1 2패스 / V2 / ABR 128)·`--no-tag`·`--progress`. 기존 옵션(`--bitrate`·`-V`·`--abr`·`--resample HZ|auto`·`--keep-rate`)과 옵션 없음의 출력은 32/44.1/48 kHz 입력에서 그대로. 옵션 없이 16/22.05/24 kHz WAV는 이제 44.1/48 kHz로 리샘플(옛 바이트는 `--keep-rate`).

### 더함 — 사용자 겉면 E-a (E-71, D-0390)
- `Settings`·`Quality`(`HighQuality` = V1 2패스, `Standard` = V2, `Small` = ABR 128, 고급 `Cbr`·`Abr`·`Vbr`, `Quality::COMPATIBLE` = CBR 192)·`OutputRate`(`Auto`·`Keep`·`Fixed`).
- `encode`·`encode_i16`·`encode_with_progress`(진행률 0..=1, V1은 두 패스를 합쳐 셈).
- `Encoder::from_settings`(스트리밍 — 1패스, gapless 태그 없음)·`Encoder::finish`(flush + drain).
- `ErrorKind`(`InvalidInput`·`InvalidOption`·`Internal`)와 `EncodeError::kind`.
- `Settings::stream_sample_rate`.
- 바뀌지 않은 것: 기존 공개 항목 전부, `encode_to_vec`과 모든 설정의 출력 바이트(겉면 바이트 = 같은 뜻의 `EncoderConfig` 바이트).

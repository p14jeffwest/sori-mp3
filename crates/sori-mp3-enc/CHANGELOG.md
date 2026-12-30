# sori-mp3-enc 변경 기록

라이선스: GPL-3.0-only 또는 상용(D-0438, `COMMERCIAL.md`) — 0.3.0이 첫 공개판(E-84; 그 전에는 비공개, D-0030·D-0031). 0.1 전까지 버전 번호는 워크스페이스 0.0.x, 0.1.0부터 enc 따로. D-0390 Q7: 0.1에서 **사용자 겉면만 굳히고, 출력 바이트는 minor마다 음질 개선으로 바뀔 수 있다**(같은 버전 안에서는 결정적, D-0012).

## 0.3.1 — 2026-12-30

> 모든 설정의 출력 바이트가 0.3.0과 다르다(E-94b). 겉면 API는 그대로다.

### 품질 — CBR 256·V2 고역 (출력 바이트 변경: CBR 256과 VBR V2만)
- `Quality::Cbr(256)`·`Quality::Vbr(2)`(CLI `-b 256`·`-V 2`): **C70**(S-79, 설계 14 §2.4)을 기본으로 — sfb 21(약 16 kHz 위, 스케일팩터 없는 밴드)의 잡음 목표를 그 에너지의 −12 dB로 두고, 이득 탐색 **전** 시작 이득을 sfb 21 목표 쪽으로 당긴다(256 최대 4단, V2 최대 2단). 이득 탐색이 비트 때문에 걸음을 키울 때 sfb 21이 가장 먼저 통째 0이 되던 '구멍'(256 sori 0.58 대 LAME 0.14)을 줄인다.
- 이유(T-180, 공개 24 사전 문턱 통과): ViSQOL CBR 256 +0.049 [+0.028, +0.070]·V2 +0.028 [+0.013, +0.044], 2f 비열등(+0.07·−0.04), V2 크기 +2.74 %. CBR 192·320·ABR 256은 불통과라 이번에는 켜지 않음.
- 켜지는 곳: 보통 프리셋, MPEG-1 44.1/48 kHz 스트림(32 kHz·MPEG-2/2.5는 그대로), 모노·스테레오. V2만(정수 V — V1·V3·`HighQuality`는 그대로).
- `lab`: `Hf21`이 기본 빌드에도, `Overrides::no_hf21`(끔 = 0.3.0 바이트). 실험 `set_hf21`·conformance `--hf21`은 `experiments` 뒤 그대로.
- 바뀌지 않은 것: 다른 모든 CBR·VBR·ABR·프리셋의 바이트(합성 7입력 × 25설정 CLI 지문 151/151 + 바뀐 22칸은 모두 256·V2), 겉면 이름. CBR 256은 크기 그대로.
- 비용: enc wasm(size-probe) 209 917 → 212 010 B(+2 093, D-0013 상한 204 800은 D-0447 ①로 넘김을 받은 상태에서 더 늘어남 — STATUS 보고).

### 품질 — CBR 112·128 고역 구멍 (E-90, D-0470; 출력 바이트 변경: CBR 112와 128만)
- `Quality::Cbr(112)`·`Cbr(128)`(CLI `-b 112`·`-b 128`): **C71**(S-80, 설계 14 §3.2.4 문턱 근처 살리기)을 기본으로 — sfb 17–20(약 12–16 kHz)에서 자기 마스크 때문에 0이 될 밴드 가운데 에너지가 마스크 아래 18 dB 안인 것은 마스크를 그 에너지의 −3 dB로 내려 몇 개의 ±1 줄로 남긴다(시간 구멍 128 sori 0.077 대 LAME 0.010).
- 이유(T-181, 공개 24 사전 문턱 통과): ViSQOL CBR 112 +0.152·128 +0.072, 2f +0.53·+0.31, −3 아래 0. **CBR 128은 LAME 대비 ViSQOL −0.017·2f +0.04(둘 다 구간 0 포함)**. ABR 128은 불통과(어택 항목 프리에코)라 켜지 않음. 128에는 C70을 켜지 않음(C71 몫을 깎음).
- 켜지는 곳: 보통 프리셋, MPEG-1 44.1/48 kHz 스트림(32 kHz·MPEG-2/2.5는 그대로), 모노·스테레오. CBR 크기 그대로.
- `lab`: `Rescue`가 기본 빌드에도, `Overrides::no_rescue`(끔 = E-90 전 바이트). 실험 `set_rescue`·conformance `--rescue`·통계 `rescue_hits`는 `experiments` 뒤.
- 비용: enc wasm(size-probe) 212 015 → 213 128 B(+1 113).

### 품질 — VBR V2 배분·리저버 (E-91, D-0471; 출력 바이트 변경: VBR V2만)
- `Quality::Vbr(2)`(CLI `-V 2`): **all3**(S-81, 설계 17 §10.23)을 기본으로 — ① 1패스 대칭 **G-k**(곡이 지금까지 쓴 비트율 → 전역 잡음 목표 오프셋, β 1700·k̄ 146.47 kbps·n₀ 32·c 4352), ② **C72 리저버 지킴**(수위를 400 B까지 프레임마다 최대 64 B씩 채우고 그 밑으로 내려가지 않게 한 칸 긴 프레임을 고름 — 담을 수 없는 큰 프레임에서만 꺼냄; PE 없는 수위 규칙), ③ **C71**(CBR 112·128과 같은 `17:18:3`). 기본 L′ −5594(공개 24 평균 크기를 main에 맞춤). V2의 C70(E-89)은 그대로.
- 이유(T-182, 공개 24 사전 문턱 통과): ViSQOL +0.045 [+0.003, +0.086], 2f +0.70, −3 아래 0, 크기 −0.06 %. LAME 대비 ViSQOL −0.034·2f −0.95(둘 다 구간 0 포함 — 유의한 손해가 사라짐). `main_data_begin` 평균 46 → 438 B(LAME 462).
- 켜지는 곳: 보통 프리셋, MPEG-1 44.1/48 kHz 스트림(32 kHz·MPEG-2/2.5는 그대로), 모노·스테레오. V2만(정수 V — V1·V3·`HighQuality`는 그대로). 1패스라 조각 길 = 한 번에.
- `lab`: `ReservoirHold`·`GK_V2`·`GK_V2_L_PRIME`·`V2_HOLD`가 기본 빌드에도, `Overrides::no_v2_all3`(끔 = E-91 전 바이트). 실험 `set_vbr_hold`·`--vbr-hold`·통계 `vbr_mdb_sum`은 `experiments` 뒤.
- 고침(측정 전용): conformance의 통계 길(`--vbr-census`·`--hole-census` 등)이 V4 C68을 앞 10 s 앞보기로 정해 긴 곡에서 기본 바이트와 달랐던 것 — `Encoder::decide_on_whole`(실험)로 입력 전체에서 정함(= `encode_to_vec`).
- 비용: enc wasm(size-probe) 213 246 → 214 075 B(+829).

### 품질 — CBR 192 고역 지킴·112 닿음 (E-92, D-0472; 출력 바이트 변경: CBR 192와 112만)
- `Quality::Cbr(192)`(CLI `-b 192`, `COMPATIBLE`): **C70**(E-89와 같은 sfb 21 잡음 목표 −12 dB, 시작 이득 당김 최대 2단)에 **S-82 near 지킴**(δ 10 — sfb 21 에너지가 자기 마스크 아래 10 dB 안인 그래뉼에서만 목표·당김; 들리지 않을 sfb 21에는 비트를 쓰지 않음)을 붙여 기본으로.
- `Quality::Cbr(112)`(CLI `-b 112`): C71(E-90) 위에 **S-82 닿음** `pull:2` — 살린 밴드의 스케일팩터가 이미 최대인데도 걸음이 목표보다 거칠면 전역 이득을 최대 2걸음(스케일팩터 단위) 내리고 다른 밴드의 sf를 그만큼 줄여(걸음 그대로) 그 밴드만 고와지게 한다. CBR 128은 그대로(닿음 없음).
- 이유(T-183, 공개 24 사전 문턱 통과): Ⓖ192 ViSQOL +0.022·2f −0.23(−3 아래 1), **LAME 대비 ViSQOL +0.002**·2f −1.04(유의한 손해 없음); Ⓡ112 ViSQOL +0.036·2f −0.02. Ⓖ320·Ⓡ128은 불통과라 켜지 않음.
- 켜지는 곳: E-89–E-91과 같음(보통 프리셋, `RateTable::Auto`, 이득 탐색 길, MPEG-1 44.1/48 kHz, 모노·스테레오). CBR 크기 그대로. 판정 갈래 `--hf21 12:2 --hf21-guard 0:10:-`·`--rescue 17:18:3 --reach pull:2`와 같은 바이트.
- `lab`: `Hf21Guard`·`Reach`가 기본 빌드에도. 끔은 기존 스위치가 덮는다 — `no_hf21`(192 행과 그 지킴), `no_rescue`(112 행과 그 닿음) = E-92 전 바이트에서 그 몫을 뺀 것. 실험 `set_hf21_guard`·`set_reach`·통계 `hf21_skips`·`rescue_hits`는 `experiments` 뒤.
- 시험 고정(P-12 §5 ⑤, 특허 검토 자료): V2의 C72(E-91)는 **상한에 걸리지 않는 스트림에서 모든 그래뉼의 부호화 값(사이드 인포의 `main_data_begin` 밖 전부·스테레오 모드)과 디코드 PCM이 C72 끔과 같고 프레임 길이 지수와 리저버 수위만 바뀐다**(`src/e92_tests.rs`).
- 바뀌지 않은 것: 다른 모든 설정의 바이트(합성 7입력 × 20설정 CLI 지문 — 바뀐 칸은 모두 44.1/48 kHz의 `-b 192`·`-b 112`), 32 kHz·MPEG-2/2.5, 겉면 이름.
- 비용: enc wasm(size-probe) 214 075 → 215 797 B(+1 722).

### 품질 — VBR 고역 띠 지킴 (E-93, D-0475; 출력 바이트 변경: VBR V0·V2·V4만)
- `Quality::Vbr(0)`·`Vbr(2)`·`Vbr(4)`(CLI `-V 0`·`-V 2`·`-V 4`): **C74**(S-83, 설계 14 §3.2.5 고역 띠 지킴)를 기본으로 — long sfb 17–20(바닥 값은 21까지)에서 채널 자리의 앞 long 그래뉼이 켰던 밴드를 최대 8그래뉼 동안 켜 둔다. (A) 시작에서 그 밴드의 스케일팩터를 가장 큰 줄이 1로 양자화되게(최대를 넘으면 전역 이득을 최대 2단 당김), (B) 양자화 뒤 그래도 전부 0이면 가장 큰 줄에 ±1 하나(그 에너지가 밴드 에너지 이하일 때, 그래뉼 예산 안). 15–19 kHz가 프레임마다 켜졌다 꺼졌다 하는 것을 줄인다.
- 이유(T-184, 공개 24 사전 문턱 통과): V2 ViSQOL +0.016·2f +0.05, V4 +0.021·+0.51, V0 +0.006·+0.04(×rt는 다시 잰 값 −2.8 %로 문턱 안 — D-0475). 15–19 kHz 꺼진 프레임 V2 0.319 → 0.250(LAME 0.214). V2 크기 +0.61 %·V4 +0.41 %·V0 +0.15 %.
- 켜지는 곳: 보통 프리셋, `RateTable::Auto`, 이득 탐색 길, MPEG-1 44.1/48 kHz, 모노·스테레오. 정수 V 0·2·4만(V1·V3·V5–V9·`HighQuality`·CBR·ABR은 그대로). V2의 all3(E-91)·C70(E-89), V4의 G-k + C68(E-83)과 함께 — 판정 갈래 `--hf-keep 17:8:2:s:f`와 같은 바이트.
- `lab`: `HfKeep`이 기본 빌드에도, `Overrides::no_hf_keep`(끔 = E-93 전 바이트). 실험 `set_hf_keep`·conformance `--hf-keep`·통계 `keep_hits`는 `experiments` 뒤.
- 바뀌지 않은 것: 다른 모든 설정의 바이트(합성 7입력 × 21설정 CLI 지문 — 바뀐 칸은 모두 `-V 0`·`-V 2`·`-V 4`), 32 kHz·MPEG-2/2.5, 겉면 이름.
- 비용: enc wasm(size-probe) 215 887 → 219 357 B(+3 470).

### 품질 — Huffman region 탐색 (E-94·E-94b, D-0484·D-0490; 출력 바이트 변경: 모든 설정)
- 모든 스트림의 long 그래뉼: Huffman `region0_count`·`region1_count`를 설계 08 §5.3 고정 규칙 대신 128조합에서 비트가 가장 적은 것으로(각 region 표는 08 §5.4 규칙 그대로, 같은 비트면 고정 규칙). **무손실** — 값은 그대로이고 비트만 준다. CBR은 남는 비트가 리저버로(크기 같음), VBR은 프레임이 작아짐: V0 −0.7…−1.0 %·V2 −1.1 %·V4 −1.1…−1.2 %(공개 24·비공개 20).
- 품질 확인(판정 아님): ViSQOL CBR 8칸 모두 ≥ 0, 2f 공개 24 CBR 192·256 −0.04(구간 0 포함 — 타악 두 곡) → 총괄 판단으로 켬(D-0490).
- `lab`: `Overrides::no_region_search`(끔 = E-94b 전 바이트). conformance `--region-search on|off`.

### 품질 — V2 어택 그래뉼 잡음 목표 (E-95, D-0513; 출력 바이트 변경: VBR V2만)
- `Quality::Vbr(2)`(CLI `-V 2`): **C102**(S-99, 설계 14 §2.4.16)를 기본으로 — SHORT 그래뉼의 VBR 잡음 목표에 `ΔL` 1536을 더한다(C45 `vbr_short_dl` 위). 어택 그래뉼이 비트를 조금 더 받는다. 블록 종류만 보는 상수이고 다시 부호화하지 않는다.
- 이유(T-192, 공개 24 판 평균 판정 ⓐ–ⓕ 통과): 최악 d 0.00·−3 아래 0, ViSQOL +0.0034(95 % 하한 +0.0008), d 2f +0.78, 비공개 −3 아래 0, ×rt +0.1 %, 크기 +0.43 %. 곡별 2f 흔들림(SD) 0.38 → 0.24(LAME 0.52), LAME 대비 2f −0.79 → −0.01.
- 켜지는 곳: 보통 프리셋, `RateTable::Auto`, 이득 탐색 길, MPEG-1 44.1/48 kHz, 모노·스테레오. V2만(정수 V — V1·V3·`HighQuality`·CBR·ABR은 그대로). V2의 all3·C70·C74·region 탐색과 함께 — 판정 갈래 `--short-dl 1536`과 같은 바이트.
- `lab`: `Overrides::no_short_dl`(끔 = E-95 전 바이트). 실험 `set_short_dl`·conformance `--short-dl`은 `experiments` 뒤(부르면 값을 대신함).
- 바뀌지 않은 것: 다른 모든 설정의 바이트(합성 7입력 × 21설정 CLI 지문 — 바뀐 칸은 모두 44.1/48 kHz의 `-V 2`), 32 kHz·MPEG-2/2.5, 겉면 이름.
- 비용: enc wasm(size-probe) 227 835 → 227 942 B(+107).

### 품질 — CBR 320 어택·고역 개선 (E-96, D-0560; 출력 바이트 변경: CBR 320 스테레오만)
- `Quality::Cbr(320)`(CLI `-b 320`), 두 채널: **QC 묶음**을 기본으로 —
  - 어택 SHORT 그래뉼: 가장자리 창 앞 창의 sf 올림을 하지 않음(C115 W1 E 12 dB + G1 깊이 35 dB), SHORT 단위는 `scalefac_scale = 0`을 지킴(C114, 지킴 5), 어택 판정 기준 자리를 첫 후보 쪽으로 4칸(C116).
  - 긴 M/S 그래뉼: S 단위가 자기 마스크 아래 8걸음에 필요한 만큼을 넘는 비트의 절반을 M으로(C98), S 잡음이 L·R에서 M 잡음 위로 올라가는 그래뉼은 옮기지 않고(C107, 6걸음), 한 그래뉼에 512비트까지(C110).
- 근거 수치(T-194 개발 세트 110 판 6, T-195 처음 보는 26곡 판 6 — 2코어 명령 수):
  - T-195: ViSQOL 모노 +0.030 [95 % 하한 +0.016], L +0.017·R +0.019(하한 > 0), 최악 2f −0.31·−3 아래 0, 2f 차 −0.01(하한 −0.05). 왜곡 블록 2 569 → 1 728(LAME 22). LAME 대비 ViSQOL 모노 차 −0.068 → −0.038(차의 약 44 %를 닫음).
  - 명령 수 +2.98 %(S-105 네 곡).
- 켜지는 곳: 보통 프리셋, `RateTable::Auto`, 이득 탐색 길, 블록 전환 켬, MPEG-1 44.1/48 kHz, 두 채널. CBR 320만(다른 CBR·VBR·ABR·모노·32 kHz·MPEG-2/2.5는 그대로). CBR 크기 그대로.
- `lab`: `Overrides::no_c320_qc`(끔 = E-96 전 바이트). 부품별 실험 손잡이(`set_edge_window_cbr`·`set_short_scale0_cbr`·`set_gate_anchor`·`set_s_to_m21`·`set_c98_guard`·`set_c98_cap` 등, conformance `--edge-win`·`--short-scale0`·`--gate-anchor`·`--short-guard`·`--sm21`·`--c98-guard`·`--c98-cap`)은 `experiments` 뒤 그대로 — 부르면 그 몫을 대신한다.
- 바뀌지 않은 것: 다른 모든 설정의 바이트(합성 7입력 × 21설정 CLI 지문 — 바뀐 칸은 모두 44.1/48 kHz 스테레오 `-b 320`), 겉면 이름.
- 비용: enc wasm(size-probe) 228 088 → 232 770 B(+4 682).

### 품질 — CBR 320: 비트 배분·대역폭 개선 (E-97, D-0633; 출력 바이트 변경: CBR 320 스테레오만)
- `Quality::Cbr(320)`(CLI `-b 320`), 두 채널: E-96 묶음 위에 **`s40`** — S-123 ⓑ(이득 탐색 전 한 번 스케일팩터 줄이기, 4 kHz 아래 12·위 4단) + S-125 쉼(자기 상승 3 dB 이상인 그래뉼은 줄이지 않음), 조건 없는 M/S(수준 ① 규칙에서 `ρ` 조건 둘 다 뺌), (b2) 문턱 15 → 12 dB, C112 어택 고정 인출(상승 15·20·30 dB 계단 모두 그래뉼당 800비트, 프레임 상한 3200·바닥 64 B·채움 400 B·갚음 1/16), S-132 S 에너지 비율 나눔(`a` 0.400·`c` 0.580 — 켜면 C98·C107·C110은 꺼짐), 자르는 자리 44.1 kHz 20 098 Hz·48 kHz 20 375 Hz.
- 수치: 처음 보는 27곡에서 앞 판보다 ViSQOL +0.038 [+0.022, +0.054](T-207).
- 켜지는 곳: E-96과 같음(CBR 320, 두 채널, 블록 전환, 보통 프리셋, `RateTable::Auto`, 이득 탐색 길, MPEG-1 44.1/48 kHz — 그리로 리샘플되는 입력 포함). CBR 크기 그대로. 호출자가 저역 통과를 정했으면(`lowpass_hz`·`no_lowpass`) 그 값을 지키고 나머지는 켠다.
- `lab`: `Overrides::no_c320_s40`(끔 = E-97 전 바이트, E-96 기본). `no_c320_qc`는 `s40`도 함께 끈다(= E-96 전 바이트). 부품별 실험 손잡이(`set_gg_driven_scale`·`set_gg_rest`·`set_ms_rho`·`set_pre_gate_db`·`set_need_draw`·`set_side_split`, conformance `--gg-driven`·`--gg-rest`·`--ms-rho`·`--b2-gate`·`--rise-draw`·`--side-split`)은 `experiments` 뒤 그대로 — 부르면 그 몫을 대신한다.
- 바뀌지 않은 것: 다른 모든 설정의 바이트(합성 7입력 × 21설정 CLI 지문 — 바뀐 칸은 모두 44.1/48 kHz 스테레오 `-b 320`), 모노·32 kHz, 겉면 이름.
- 비용: 명령 수(S-114 네 곡) 앞 판 대비 −2.07·−3.89·+2.00·−1.67 %(평균 −1.41 %; conformance `s40` 갈래와 ±0.02 %), size-probe `enc`(네이티브 `wasm-size` 프로필 `.text`) 358 601 → 362 265 B(+3 664) — 이 컨테이너에 wasm32 표준 라이브러리가 없어 wasm 크기는 CI 표에서.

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

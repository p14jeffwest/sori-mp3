# 리샘플러 골든 출력 (18 §7 ②)

고팡(gopang.app)의 리샘플러(같은 저자 소유 — D-0177·D-0182) `Resampler`를 그대로 빌드해(release, x86-64) 만든 출력이다. 입력은 `tests/resample_golden.rs`의 `signal()`(같은 코드)로 만든 4096 프레임, 한 번 `push` 뒤 `finish`. 파일 이름 `<입력Hz>_<출력Hz>_<채널>ch_<sine|chirp|noise>.f32`, 채널 섞인 f32 little-endian. 2026-11-07 enc 세션이 만들었다.

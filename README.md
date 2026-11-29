# Antigravity CLI Viewer

Antigravity CLI의 로컬 대화 인덱스와 로그를 읽는 GPUI 데스크톱 뷰어입니다. UI에는 Ely GPUI Components를 사용합니다. 데이터는 로컬에서 읽으며 서버로 전송하지 않습니다.

## 사용

앱을 실행하고 **대화** 또는 **로그**를 선택합니다. **새로고침**은 대화 목록, 로그 목록, 프로세스 상태를 다시 읽습니다. 로그는 최신 200개 파일을 보여 주며, 각 파일의 마지막 128 KiB를 읽습니다.

기본 데이터 위치는 사용자 홈 디렉터리의 `.gemini/antigravity-cli`입니다. 파일이 없거나 읽을 수 없으면 앱에 오류가 표시됩니다. 원본 파일은 수정하지 않습니다.

대화 내용은 `conversation_summaries.db`의 검색 인덱스에서 읽습니다. 인덱스는 대화 원본이 아니므로 일부 대화나 내용이 없을 수 있습니다. 각 청크에서 사용자와 에이전트 텍스트를 구분해 보여 주지만 개별 메시지의 정확한 순서는 보장하지 않습니다. 프로세스 표시는 `agy` 또는 `antigravity-cli` 이름의 프로세스 감지 결과이며, 대화별 작업 상태는 아닙니다.

## 개발

Rust 1.98 이상과 각 플랫폼의 GPUI 빌드 환경이 필요합니다. macOS에서:

```sh
cargo run --locked
cargo test --locked
```

## 릴리스

`v`로 시작하는 태그를 푸시하면 GitHub Actions가 macOS, Linux, Windows의 x64와 ARM64용 바이너리를 빌드하고 GitHub Release에 첨부합니다. 각 플랫폼의 GUI 환경과 Antigravity CLI 데이터 위치가 필요합니다.

# tern

코딩 에이전트(Codex, Claude Code 등)를 다루는 Rust + [GPUI](https://gpui.rs) 데스크톱 클라이언트예요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 기반으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴하거나 보증받거나 함께 관리하는 프로젝트가 아니에요.

## 상태

초기 골격 단계예요. 다음 순서로 진행해요.

1. GPUI 클라이언트가 upstream Node 서버에 붙어서, 스레드 목록, 채팅, 승인처럼 직접 쓰는 화면부터 동작하게 만들어요.
2. 클라이언트와 서버가 함께 쓰는 와이어 타입을 `crates/protocol`로 옮겨요.
3. 서버 기능을 하나씩 `crates/server`로 옮겨서 Node 서버를 대체해요.

## 구조

```text
crates/
	app/        GPUI 데스크톱 앱 (바이너리 이름: tern)
	client/     서버 연결과 그 위의 상태 (upstream packages/client-runtime 포팅)
	protocol/   클라이언트와 서버가 공유하는 와이어 타입 (upstream packages/contracts 포팅)
	server/     upstream apps/server의 Rust 포팅
UPSTREAM_REF   포팅 기준점인 opficdev/t3code 커밋 SHA
upstream/      기준점 커밋의 체크아웃 (gitignore, scripts/fetch-upstream.sh로 받음)
```

## 실행

macOS와 Xcode(Metal 셰이더 컴파일러 포함)가 필요해요. Rust 버전은 `rust-toolchain.toml`을 따라 rustup이 맞춰 줘요.

```sh
git clone https://github.com/opficdev/tern.git
cd tern
cargo run -p tern
```

아직 tern이 서버를 직접 띄우지 않아서, 실행 중인 서버 주소와 토큰을 환경 변수로 넘겨야 스레드 목록이 보여요.

```sh
TERN_SERVER=ws://127.0.0.1:3773 TERN_TOKEN=<토큰> cargo run -p tern
```

빌드에는 upstream 코드가 필요 없어요. 포팅할 때 참고하려면 `./scripts/fetch-upstream.sh`로 받아 주세요.

## upstream 기준점

`UPSTREAM_REF`에 적힌 커밋이 "upstream의 어느 커밋까지 따라왔는지"를 나타내요. `./scripts/fetch-upstream.sh`는 그 커밋을 `upstream/`에 shallow로 받아요. `upstream/`은 gitignore돼 있어요.

upstream 변경을 반영할 때는 기준점을 올리는 커밋을 따로 만들어요.

```sh
./scripts/fetch-upstream.sh --bump
git commit -am "chore(upstream): bump to $(git -C upstream rev-parse --short HEAD)"
```

submodule을 쓰지 않는 이유는, upstream에 `.gitmodules` 항목이 없는 gitlink가 있어서 재귀 submodule clone이 실패하기 때문이에요.

## 기여 규칙

- `main`에는 PR로만 반영하고, 스쿼시 머지만 허용해요. PR 제목이 그대로 커밋 제목이 돼요.
- PR 제목은 upstream처럼 `fix(app): ...`, `feat(protocol): ...` 형식을 따라요.
- CI는 `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`를 돌려요.

## 라이선스

[MIT](LICENSE). upstream T3 Code의 저작권 표기를 함께 유지해요. T3 Code의 이름, 로고, 아이콘 같은 브랜드 자산은 쓰지 않아요([upstream TRADEMARK.md](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)).

# port-rs

Kubernetes Service와 Pod로 향하는 여러 TCP 포트포워드를 터미널에서 관리합니다. 개발 환경별로 프로필을 만들고 연결을 저장하세요. 다음에 실행하면 프로필을 선택하고 `s` 한 번으로 저장한 연결을 모두 시작할 수 있습니다.

## 시작하기

Windows에서는 Windows용 `kubectl.exe`를, Linux와 WSL에서는 Linux용 `kubectl`을 PATH에 준비하세요. 각 환경의 kubeconfig와 인증 플러그인을 사용합니다.

[최신 릴리스](https://github.com/elenscode/port-rs/releases/latest)에서 운영체제에 맞는 x86-64 압축 파일을 내려받아 풀고 터미널에서 실행하세요.

| 환경 | 다운로드 | 실행 |
| --- | --- | --- |
| Windows PowerShell | `windows-x86_64.zip`으로 끝나는 파일 | `.\port-rs.exe` |
| Linux / WSL | `linux-x86_64.tar.gz`로 끝나는 파일 | `./port-rs` |

소스에서 직접 빌드하려면 최신 안정 버전 Rust와 Cargo를 설치한 뒤 아래 명령을 실행하세요.

```sh
kubectl version --client
kubectl config get-contexts
cargo run --locked --release
```

자주 사용한다면 프로젝트 루트에서 `cargo install --locked --path .`로 설치한 뒤 `port-rs`를 실행하세요. 터미널은 최소 40열 13행이 필요하며 80열 24행 이상을 권장합니다.

### 첫 연결 만들기

1. 처음 실행하면 빈 `Default` 프로필이 열립니다. 오른쪽 연결 목록에서 `a`를 누릅니다.
2. 새 연결을 열면 이 PC의 `kubectl`이 사용하는 현재 Context와 해당 Namespace가 자동으로 채워집니다. Namespace가 지정되지 않았으면 `default`를 사용합니다. 이름을 입력하고 `Tab`으로 이동하세요.
   - **Context**에서 `F2`를 누르면 kubeconfig에 등록된 컨텍스트와 각각의 기본 네임스페이스가 표시됩니다. `*`는 현재 컨텍스트입니다. 다른 컨텍스트를 선택하면 Namespace도 그 컨텍스트의 기본값으로 바뀝니다.
   - **Namespace**에서 `F2`를 누르면 선택한 컨텍스트의 클러스터에서 네임스페이스 목록을 조회합니다. 두 목록 모두 검색어를 입력하거나 방향키로 이동한 뒤 `Enter`로 선택하세요. 조회가 안 되면 `Esc`로 돌아가 직접 입력할 수 있습니다.
   - 네임스페이스에 커서를 잠시 두면 Service·Pod 목록 조회와 포트포워딩 권한이 표시됩니다. 직접 입력했다면 `Tab`으로 이동하거나 `F5`를 누르세요.
3. **Type** 또는 **Target**에서 `F2`를 누르면 선택한 Context와 Namespace의 대상 목록이 열립니다. `Tab`으로 Service와 Pod 목록을 전환하고 이름을 검색한 뒤 `Enter`로 선택하세요.
4. 대상의 **TCP 포트 목록**이 자동으로 열립니다. 번호나 이름으로 검색하고 `Enter`로 선택하세요. Service는 서비스 포트(`port`), Pod는 각 컨테이너에 선언된 `containerPort`를 표시합니다. **Remote port**에서 `F2`로 다시 조회할 수 있습니다. 조회 권한이 없거나 포트가 선언되지 않았다면 `Esc`로 돌아가 직접 입력하세요.
5. `Tab`으로 **Local port**로 이동해 PC에서 사용할 포트를 입력하고 `Enter`로 저장합니다. 예를 들어 `service/api`의 서비스 포트가 80이고 로컬 포트가 8080이면 연결 후 `127.0.0.1:8080`으로 접근합니다.
   - 재시도 횟수를 바꾸려면 저장하기 전에 `Tab`으로 **Max retries**에 이동하세요. `Ctrl+U`로 기존 값을 지우고 0~255 사이의 정수를 입력합니다. 기본값은 3회이며 0으로 설정하면 연결이 끊겨도 재시도하지 않습니다.
6. `Space`로 한 항목을 실행하거나 `s`로 프로필을 실행합니다. 대상 하나에 포트가 여러 개면 포트 쌍별로 항목을 만드세요.
7. `Tab`으로 프로필 목록에 이동한 뒤 `a`를 누르면 프로필을 추가할 수 있습니다. 프로필을 바꿔도 기존 연결은 유지됩니다.

편집 중 Context, Namespace 또는 Type을 바꾸면 이전 Target과 Remote port가 지워집니다. Target만 바꾸면 Remote port가 지워집니다. Local port는 유지됩니다.

## 단축키

| 키 | 동작 |
| --- | --- |
| `Tab` | 프로필과 연결 목록 사이 이동 |
| `↑` / `↓`, `k` / `j` | 항목 선택 |
| `a` / `e` / `d` | 현재 목록에 추가 / 선택 항목 수정 / 삭제 확인 |
| `Space` / `r` | 선택한 연결 시작·중지 / 재시작 |
| `s` / `x` | 선택한 프로필 전체 시작 / 중지 |
| `l` | 상세 정보와 로그 확대. 방향키, Page Up/Down으로 스크롤하고 End로 최신 로그 이동 |
| `w` | 모든 프로필의 권한 경고와 인증 오류 확인. 메인 화면의 `w Access` 옆 숫자는 보관 중인 기록 수 |
| `?` | 도움말 및 설정 경로 표시 |
| `q` | 메인 화면에서 앱이 시작한 연결을 정리하고 종료 |
| `Ctrl+C` | 어느 화면에서나 연결을 정리하고 종료 |

편집할 때는 `Tab`과 `Shift+Tab`으로 이동하고 `Ctrl+U`로 현재 입력란을 지웁니다. `Esc`는 검색 또는 편집 취소, `Enter`는 검색 결과 선택 또는 설정 저장입니다. 삭제는 `y`로 확정합니다. 실행 중인 연결은 수정·삭제 전에 먼저 중지하세요.

## 설정

| 환경 | 기본 파일 |
| --- | --- |
| Windows | `%APPDATA%\port-rs\config.toml` |
| Linux / WSL | `$XDG_CONFIG_HOME/port-rs/config.toml` 또는 `~/.config/port-rs/config.toml` |

`port-rs --config ./dev.toml`로 별도의 설정 파일을 지정할 수 있습니다. 이 파일에는 프로필과 연결 정보만 저장됩니다. 컨텍스트 조회와 클러스터 인증은 앱을 실행한 환경의 `kubectl`과 `KUBECONFIG` 설정을 따릅니다. 앱에서 다른 컨텍스트나 네임스페이스를 선택해도 kubeconfig는 변경되지 않습니다. 이후 `kubectl`의 현재 컨텍스트가 바뀌어도 이미 저장한 연결은 저장된 값을 유지합니다.

아래는 서로 다른 컨텍스트를 한 프로필에 저장한 예입니다. 편집 화면에서 저장할 때 고유 ID가 자동으로 생성됩니다. 파일을 직접 수정할 때는 앱을 종료하고 각 프로필과 항목의 ID가 서로 다른지 확인하세요.

```toml
version = 1

[[profiles]]
id = "e426d432-fc26-49d2-a73a-a215c2843d37"
name = "Development"

[[profiles.forwards]]
id = "db78c846-b68c-4440-b261-a5b8a7876449"
name = "api"
context = "dev"
namespace = "backend"
kind = "service"
target = "api"
local_port = 8080
remote_port = 80
max_retries = 3

[[profiles.forwards]]
id = "91fb7480-1fde-47a5-b0c1-5ada2210dedd"
name = "redis"
context = "shared"
namespace = "cache"
kind = "pod"
target = "redis-0"
local_port = 16379
remote_port = 6379
```

각 변경은 같은 디렉터리의 임시 파일에 쓴 뒤 기존 파일을 교체합니다. 시작 시 설정 해석이나 검증이 실패하면 원본을 유지하고 오류를 표시합니다. 실행 상태와 로그는 저장되지 않습니다.

## 연결과 오류 처리

- 로컬 주소는 `127.0.0.1`로 고정하고 포트는 1부터 65535까지 숫자로 지정합니다. 같은 프로필에서는 로컬 포트를 중복 저장할 수 없습니다. 다른 프로필과 충돌하면 이미 실행 중인 연결이 유지됩니다.
- `Running`은 `kubectl`이 로컬 포트를 열었다는 뜻입니다. 원격 애플리케이션의 응답 여부는 해당 프로토콜의 클라이언트로 확인하세요.
- 최초 연결에 실패하면 재시도 없이 `Failed`로 표시합니다. 연결이 끊기면 해당 연결의 `max_retries`만큼 재시도합니다. 기존 설정에 이 항목이 없으면 기본값인 3회를 적용합니다. 권한 거부, 인증 실패, 로컬 포트 충돌이 확인되면 재시도를 중단합니다.
- 재시도 대기 시간은 1초, 2초, 4초, 8초, 16초 순으로 늘어나며 이후에는 30초로 유지됩니다. 30초 이상 연결을 유지하면 재시도 횟수가 초기화됩니다. 연결을 중지하거나 앱을 종료하면 대기 중인 재시도도 취소됩니다.
- Service는 재실행할 때 일치하는 Pod를 다시 찾습니다. 직접 지정한 Pod는 같은 이름으로만 재시도합니다. 배포 후 Pod 이름이 변경되면 항목을 수정하세요.
- 실패 원인은 `l`로 확인하세요. 연결별 최근 로그 200개를 UTC로 표시합니다. 오류를 해결한 뒤 `r`로 다시 시작할 수 있습니다.

### 네임스페이스 권한 미리 확인

Namespace 입력란에 이동하거나 `F2` 목록에서 항목에 커서를 두면 0.3초 후 선택한 컨텍스트의 클러스터에 `kubectl auth can-i`로 다음 세 가지 권한을 확인합니다. 실제 포트포워딩 연결은 열지 않습니다.

| 화면 표시 | 확인하는 권한 |
| --- | --- |
| Services | Service 목록 조회 (`list services`) |
| Pods | Pod 목록 조회 (`list pods`) |
| Forward | Pod 포트포워딩 생성 (`create pods --subresource=portforward`) |

`Allowed`는 허용, `Denied`는 거부, `Unknown`은 인증 오류나 시간 초과 등으로 확인할 수 없다는 뜻입니다. 좁은 화면에는 각각 `Yes`, `No`, `?`로 표시합니다. 같은 편집 화면에서 컨텍스트를 바꾸기 전까지 네임스페이스별 결과를 재사용합니다. `F5`로 현재 항목을 다시 확인할 수 있습니다.

결과와 관계없이 직접 입력과 저장이 가능합니다. 실제 연결에는 개별 Service나 Pod 조회 등 추가 권한이 필요할 수 있습니다.

### 권한 경고와 인증 오류

메인 화면에서 `w`를 누르면 검색창을 닫거나 연결 추가를 취소한 뒤에도 거부된 작업, 컨텍스트, 네임스페이스를 확인할 수 있습니다. 네임스페이스 목록 조회는 클러스터 단위이므로 `(cluster)`로 표시합니다. 권한 로그는 최근 200건을 UTC로 기록하며 앱을 종료하면 사라집니다.

- **[WARN] Forbidden** — 목록이나 포트 정보를 조회할 권한이 없습니다. `Esc`로 돌아가 이름이나 포트를 직접 입력할 수 있습니다. 예를 들어 네임스페이스 목록을 볼 수 없어도 이름을 직접 입력하면 그 안의 Service를 조회할 수 있는 경우가 있습니다.
- **[ERROR] Forbidden** — 포트포워딩이 거부됐습니다. 해당 네임스페이스에서 대상 조회 권한과 `pods/portforward` 권한을 확인하세요. 연결별 로그(`l`)에도 기록됩니다.
- **[ERROR] Unauthorized** — 인증에 실패했습니다. 해당 컨텍스트의 자격 증명을 확인하고 필요하면 별도 터미널에서 다시 로그인하세요.

권한 로그는 실제 조회나 포트포워딩 중 발생한 `kubectl` 오류 메시지를 기준으로 분류합니다. 사전 확인 결과, 오류 원문, 인증 정보는 권한 로그에 저장하지 않습니다.

## 개발 및 검증

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release
```

자동 테스트는 클러스터 없이 실행합니다. 테스트용 `kubectl`을 Rust로 빌드해 실제 자식 프로세스와 로컬 TCP 포트를 사용하므로 루프백 통신을 허용하는 환경이 필요합니다. GitHub Actions는 Windows와 Ubuntu에서 같은 검사를 실행합니다.

실제 환경에서는 테스트용 Service와 Pod를 서로 다른 로컬 포트에 등록하고 재실행 후 `s`로 시작하세요. 각 포트로 요청을 보내 응답을 확인하고, Service의 대상 Pod가 교체될 때 재연결되는지 확인하세요. `q`로 종료한 후 두 로컬 포트를 다시 사용할 수 있어야 합니다.

# k8s-manager

Kubernetes 클러스터 상태를 보고 관리하는 macOS 데스크톱 앱입니다 (Rust + GPUI).
화면에서 하는 모든 동작은 **실제로 실행되는 kubectl 명령**을 먼저 보여 주고, 사용자가 `실행`을 눌러야 실행됩니다.
앱을 쓰다 보면 kubectl 명령에 익숙해지는 것이 목표입니다.

기획 문서: [docs/PLAN.md](docs/PLAN.md)

## 준비 (macOS)

1. Xcode 설치 후 `sudo xcode-select -s /Applications/Xcode.app` (GPUI가 Metal 셰이더를 컴파일합니다)
2. Rust: `rustup` 설치 (버전은 `rust-toolchain.toml`이 1.100.1로 고정)
3. 도구: Docker Desktop을 켜고 `brew install kubectl kind`

```sh
cargo run -p k8sm-app
```

kubeconfig가 없거나 context가 하나도 없으면 **시작 / 환경** 화면이 열립니다. 거기서 도구 버전을 확인하고
`클러스터 만들기 명령`을 누르면 `kind create cluster --name k8sm` 이 명령 패널에 올라옵니다. 실행하면
진행 상황이 패널에 흐르고, 끝나면 `kind-k8sm` context가 자동으로 나타납니다.

Naver Cloud NKS 같은 원격 클러스터도 kubeconfig에 context가 있으면 그대로 고를 수 있습니다.
앱은 kubeconfig를 **읽기만** 하고 current-context를 바꾸지 않습니다.

## 화면

| 영역 | 내용 |
| --- | --- |
| 위쪽 | context / namespace 선택, 터미널 기준 표시(앱 선택과 다르면 경고와 맞추는 명령), 원격 클러스터 경고 |
| 왼쪽 | 리소스(Namespaces, Pods, Deployments, Services, Events), 클러스터 구조, 히스토리, 세션, YAML 편집기, 시작 / 환경 |
| 가운데 | 목록. 위에 `이 목록과 같은 결과를 터미널에서 보려면:` 과 kubectl 명령(완전한 형태 / 짧은 형태 복사) |
| 오른쪽 | 선택한 리소스의 describe, YAML, 로그, 삭제, scale, rollout, expose, port-forward |
| 아래 | 명령 패널: 실행 예정 명령(직접 고칠 수 있음), 실행 / 지우기, 원격 확인 입력, 실행 중 표시와 취소, 결과 |

### 클러스터 구조

왼쪽 **클러스터 구조**에서 클러스터 전체를 박스와 선으로 그린 그림으로 봅니다. 5초마다 다시 읽고, 전체 namespace / 선택한 namespace 범위를 고를 수 있습니다.

- **물리**: 왼쪽에 Node(머신), 오른쪽에 Pod. 선은 "이 Pod가 이 Node에서 실행 중"(`spec.nodeName`). 아직 배치되지 않은 Pod는 "스케줄 대기" 박스에 이어집니다. 같은 정보: `kubectl get nodes -o wide`, `kubectl get pods -A -o wide`
- **논리**: namespace마다 Deployment → ReplicaSet(또는 DaemonSet 같은 컨트롤러) → Pod → Service 열. 실선은 소유(ownerReferences), 점선은 Service가 label selector로 고른 Pod입니다. 같은 정보: `kubectl get deployments,replicasets,pods,services -o wide`

박스 점 색은 상태(초록 정상, 노랑 대기/일부, 빨강 문제)입니다. 박스를 누르면 그 박스에 이어진 선이 강조되고, `kubectl describe` 를 바로 실행해(읽기 전용) 오른쪽에 결과를 보여 줍니다. 그 아래에는 관계를 터미널에서 확인하는 명령(노드별 Pod `--field-selector spec.nodeName=…`, selector로 Pod 찾기 `-l app=web`, 소유자 `jsonpath={.metadata.ownerReferences…}`, `rollout history`, EndpointSlice)이 복사 버튼과 함께 나옵니다.

## 안전 규칙 (요약)

- 셸을 거치지 않고 argv로 직접 실행합니다. `|`, `>`, `;`, `$()` 같은 셸 문법은 거절합니다.
- `kubectl` 만 실행합니다. `kind create/delete cluster` 는 시작 화면에서만 됩니다.
- `--context` 와 `-n` 이 빠지면 앱이 넣고, 넣은 명령을 보여 준 뒤 다시 `실행`을 눌러야 실행됩니다.
- 원격 클러스터의 변경 명령은 대상 이름을 다시 입력해야 실행됩니다.
- `default`, `kube-*` namespace 삭제는 막습니다. `exec`, `edit`, `attach`, `-w`, `logs -f` 같은 대화형 명령은 명령 패널에서 거절합니다 (로그는 로그 화면에서 스트리밍됩니다).
- `port-forward` 는 세션으로 돌고, context를 바꾸거나 앱을 끄면 모두 멈춥니다.
- 실행한 명령은 `~/.k8s-manager/history.jsonl` 에 남습니다. secret 값은 마스킹되고, 마스킹된 기록은 다시 실행할 수 없습니다.
- YAML 편집 파일은 `~/.k8s-manager/manifests/<context>/<namespace>/<kind>-<name>.yaml` 에 저장되어 터미널에서도 `kubectl apply -f` 로 쓸 수 있습니다.

## 구조

| crate | 역할 |
| --- | --- |
| `k8sm-core` | 명령 빌더, 셸 분리/인용, 정책 검사, 프로세스 실행기, 히스토리, 매니페스트, 앱 상태 머신(Event → Effect). GPUI와 클러스터 없이 테스트됩니다. |
| `k8sm-kube` | kubeconfig 읽기, kube-rs watcher, kubectl 출력 형식 이식(`printPod`, `HumanDuration`), 로그 스트림 |
| `k8sm-app` | GPUI 창과 backend(효과 실행: watcher, kubectl 실행, 세션, 히스토리) |

## 테스트

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

- `k8sm-app` 테스트는 헤드리스 GPUI 창에서 실제 클릭/입력으로 명령 패널 흐름을 검증합니다.
- Linux에서 빌드하려면 먼저 `script/setup-linux.sh` 를 실행하세요.
- 실제 kind 클러스터 통합 테스트(기본은 건너뜀):

```sh
kind create cluster --name k8sm-test
K8SM_KIND_TESTS=1 cargo test -p k8sm-kube --test kind
```

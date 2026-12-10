# k8s-manager 기획서: kubectl 학습용 데스크톱 앱

> 원본: Claude Doc "k8s-manager 기획서". 이 파일은 저장소용 사본이다. 독립 리뷰 4라운드를 거쳐 4라운드에서 "개발 승인"을 받았다(2026-12-10).

## 개요와 목표

k8s-manager는 GUI로 Kubernetes 클러스터를 보고 다루면서, 매 동작마다 실제로 실행된 kubectl 명령을 보여주는 macOS 데스크톱 앱이다. 목표는 앱을 쓰는 것 자체가 kubectl 학습이 되어, 몇 주 뒤에는 앱 없이 터미널에서 같은 일을 할 수 있게 되는 것이다.

- 학습 목표: 3개월 안에 Pod, Deployment, Service, ConfigMap, Namespace 관련 일상 작업을 터미널에서 직접 수행한다.
- 도구 목표: 로컬 kind 클러스터와 Naver Cloud Kubernetes Service(NKS)를 같은 앱에서 kubeconfig context만 바꿔 다룬다.
- 비목표: Lens나 k9s 같은 범용 운영 도구를 대체하는 것. 기능 폭보다 "명령이 보이는 것"이 우선이다.
- 기술 스택: Rust + GPUI.

## 대상 사용자와 확정된 결정 사항

주 사용자는 kubectl 경험은 거의 없지만 20년 이상 개발 경력이 있는 macOS 사용자 한 명이다. 설명은 "명령어 문법과 k8s 개념의 연결"에 집중하고, 프로그래밍 기초나 셸 사용법은 설명하지 않는다.

| 항목 | 결정 | 이유 |
| --- | --- | --- |
| 1순위 플랫폼 | macOS | 사용자 주 OS이고 GPUI가 가장 안정적인 플랫폼 |
| 클러스터 연결 | kubeconfig context 전환 방식 | 로컬과 NKS를 같은 방식으로 다룸 |
| 연습 클러스터 | kind (Docker 위에서 실행) | 자료가 많고 클러스터를 몇 초 만에 만들고 지울 수 있음 |
| 실행 방식 | 혼합: 조회는 kube-rs, 변경은 실제 kubectl 실행 | 화면 실시간 갱신과 "보여준 명령 = 실행한 명령"을 둘 다 얻음 |
| 학습 기능 수준 | MVP는 명령 표시·편집 후 실행, 이후 연습 모드 추가 | 먼저 매일 쓰는 도구가 되어야 학습이 쌓임 |
| 설명 언어 | 한국어 설명 + 영문 명령·옵션 원문 | 실제 문서와 에러 메시지는 영어이므로 원문을 그대로 노출 |

## 핵심 원칙: 명령 투명성

1. 보이는 명령 = 실행되는 명령. 생성·수정·삭제는 화면에 표시된 kubectl 명령 문자열을 그대로 실행한다. 내부 API로 몰래 처리하지 않는다.
2. 조회 화면에도 동등 명령을 붙인다. 목록과 상세 화면은 kube-rs로 그리지만, 같은 결과를 내는 명령(`kubectl get pods -n demo -o wide` 등)을 항상 함께 보여준다.
3. 실행 전에 보여준다. 변경 작업은 "명령 미리보기 → (선택) 편집 → 실행" 순서를 거친다. 삭제처럼 위험한 작업은 미리보기를 건너뛸 수 없다.
4. 결과도 원문 그대로. kubectl의 stdout, stderr, 종료 코드를 가공하지 않고 함께 보여준다.
5. 복사 한 번이면 터미널로. 모든 명령은 클릭 한 번에 복사되며, 현재 context와 namespace를 명시한 완전한 형태(`--context`, `-n` 포함)로 복사할 수 있다.

## 기능 목록과 우선순위

P0은 MVP, P1은 MVP 직후, P2는 이후 단계.

| 우선순위 | 영역 | 기능 | 익히는 명령 |
| --- | --- | --- | --- |
| P0 | 연결 | kubeconfig context 목록·전환, 현재 클러스터 표시 | `kubectl config get-contexts`, `kubectl config use-context` |
| P0 | 연결 | Namespace 목록·선택·생성·삭제(`default`, `kube-*`는 삭제 금지) | `kubectl get ns`, `kubectl create ns`, `kubectl delete ns` |
| P0 | 조회 | Pod 목록(상태, 재시작 수, 노드, 나이) 실시간 갱신. STATUS·READY·RESTARTS·AGE의 기준 구현은 kubernetes `pkg/printers/internalversion/printers.go`의 `printPod`(RESTARTS의 `3 (45s ago)` 표기 포함)와 apimachinery `pkg/util/duration/duration.go`의 `HumanDuration`(`95s`, `2m30s`, `3h20m`, `4d5h`)이며 그대로 포팅한다. fixture 기댓값은 그 Go 코드의 테스트 케이스나 실제 `kubectl get pods -o wide` 출력에서 가져온다 | `kubectl get pods -o wide`, `-w` |
| P0 | 조회 | 리소스 상세(읽기 전용 `kubectl describe` 실행 원문)와 YAML 보기 | `kubectl describe`, `kubectl get -o yaml` |
| P0 | 조회 | Pod 로그 보기·따라가기, 컨테이너 선택(kube-rs log stream + 동등 명령 표시) | `kubectl logs -f -c` |
| P0 | 변경 | Deployment 생성(이미지·레플리카 입력), 스케일, 재시작, 삭제 | `kubectl create deployment`, `kubectl scale`, `kubectl rollout restart`, `kubectl delete` |
| P0 | 변경 | Service 생성(expose)과 포트포워드 | `kubectl expose`, `kubectl port-forward` |
| P0 | 변경 | YAML 편집기에서 apply, 적용 전 diff | `kubectl apply -f`, `kubectl diff -f` |
| P0 | 학습 | 명령 패널: 미리보기, 편집 후 실행, 복사, 결과 원문 | 전체 |
| P0 | 학습 | 실행 기록(히스토리) 저장·검색·재실행 | 전체 |
| P1 | 조회 | ConfigMap·Secret 보기·생성(Secret 값은 기본 가림) | `kubectl create configmap`, `kubectl create secret generic` |
| P1 | 조회 | 이벤트 목록, Node 목록과 상태 | `kubectl get events`, `kubectl get nodes` |
| P1 | 변경 | 롤아웃 상태·히스토리·되돌리기, 이미지 변경 | `kubectl rollout status/history/undo`, `kubectl set image` |
| P1 | 변경 | Pod 셸 접속(exec) | `kubectl exec -it -- sh` |
| P1 | 학습 | 명령 해설: 각 옵션에 마우스를 올리면 뜻 표시 | 전체 |
| P1 | 학습 | 연습 모드: 명령을 직접 입력하고 앱이 정답과 비교 | 전체 |
| P2 | 조회 | Ingress, PVC/PV, Job/CronJob, StatefulSet, DaemonSet | 각 리소스의 get/describe/create |
| P2 | 조회 | RBAC(ServiceAccount, Role, RoleBinding) | `kubectl auth can-i` |
| P2 | 학습 | 미션: kind 클러스터에서 단계별 실습 과제와 자동 확인 | 전체 |
| P2 | 연결 | NKS 연결 도우미(ncp-iam-authenticator로 kubeconfig 만들기 안내) | `ncp-iam-authenticator create-kubeconfig` |

## 화면 구성

메인 창은 하나이고, 어떤 리소스를 보든 하단 명령 패널이 항상 보인다.

[와이어프레임 설명] 상단 바: Context 선택(kind-dev ▾), Namespace 선택(demo ▾), 오른쪽에 클러스터 종류 표시. 왼쪽 사이드바: 리소스(Namespaces, Pods, Deployments, Services, Events), 학습(명령 히스토리). 가운데: 리소스 목록(NAME, STATUS, AGE), 실시간 갱신. 오른쪽: 상세 탭(상세, YAML, 로그, 이벤트)과 작업 버튼(스케일, 재시작, 삭제). 하단 명령 패널: "조회" 줄(kubectl get pods -n demo -o wide, 복사), "실행 예정" 줄(kubectl scale deployment/web --replicas=3 -n demo, 편집·실행), "결과" 줄(deployment.apps/web scaled (exit 0)).

버튼을 누르면 명령이 "실행 예정" 줄에 먼저 나타나고, 사용자가 편집하거나 실행을 누른 뒤에야 클러스터가 바뀐다.

| 화면 | 언제 쓰나 | 핵심 내용 |
| --- | --- | --- |
| 시작·환경 점검 | 첫 실행, context 없음 | kubectl·kind 설치 여부와 `docker info` 성공 여부, kind 클러스터 만들기 버튼과 그 명령(`kind create cluster --name dev`) |
| 생성 폼 | Deployment·Service·Namespace 만들기 | 입력 칸을 채우면 명령 미리보기가 실시간으로 바뀜. "YAML로 보기" 전환 |
| YAML 편집기 | apply, 기존 리소스 수정 | 왼쪽 YAML, 오른쪽 `kubectl diff` 결과, 하단 `kubectl apply -f` |
| 명령 히스토리 | 복습, 재실행 | 시간순 명령 목록, context·결과별 필터, 다시 실행·복사 |
| 로그 뷰어 | Pod 문제 확인 | 따라가기(-f), 이전 컨테이너(--previous), 검색 |

## 학습 기능 설계

1단계 보기 (MVP)
- 화면 하단에 항상 떠 있는 명령 패널. 지금 화면을 만드는 조회 명령과, 방금 실행한 변경 명령이 쌓인다.
- 변경 작업은 실행 전에 명령을 보여주고, 사용자가 문자열을 직접 고쳐서 실행할 수 있다. 고친 명령도 그대로 실행된다.
- 복사 버튼은 두 가지: 짧은 형태(`kubectl get pods`)와 완전한 형태(`kubectl --context kind-dev -n demo get pods`).

2단계 이해 (P1)
- 명령 해설: 각 조각(동사, 리소스 타입/이름, 플래그)에 마우스를 올리면 한 줄 설명.
- 해설 데이터는 앱 내장 사전. 처음엔 MVP 범위 명령 30~40개.
- "같은 결과, 다른 명령" 팁: `kubectl create deployment` 대신 YAML + `kubectl apply`.

3단계 직접 치기 (P1~P2)
- 연습 모드: 사용자가 직접 친 명령을 예상 명령과 비교.
- 명령 히스토리 통계.
- 미션(P2).

## 기술 구조 개요

조회와 변경의 경로를 나눈다. 목록과 상세는 kube-rs의 watch로 실시간 갱신하고, 클러스터를 바꾸는 모든 작업은 명령 빌더가 만든 인자 배열을 실제 kubectl 프로세스로 실행한다.

[구조도 설명] 화면(GPUI) ← 앱 상태 ← kube-rs 감시자(watch, 읽기 전용) ← Kubernetes API. 화면 → 명령 빌더(폼 입력을 kubectl 인자 배열로, 조회 화면 동등 명령 생성) → 명령 미리보기를 화면에 표시 → 확인·편집 후 kubectl 실행기(인자 그대로 실행, stdout/stderr/종료 코드 수집) → Kubernetes API, 그리고 명령 히스토리(JSONL)에 기록.

명령 빌더는 명령을 문자열이 아니라 인자 배열로 다룬다. 화면 표시용 문자열은 셸 인용 규칙에 맞게 만들고, 실행은 셸을 거치지 않고 배열을 그대로 넘겨 인젝션과 인용 오류를 막는다. 사용자가 명령을 직접 편집하면 그 문자열을 셸 규칙으로 다시 쪼개 실행한다. 허용 규칙과 안전 검사는 아래 "실행 규칙과 안전" 절을 따른다.

| 크레이트 | 역할 | GPUI 의존 |
| --- | --- | --- |
| `k8sm-core` | 명령 모델, 명령 빌더, 명령 해설 사전, 히스토리 저장, kubectl 실행기 | 없음 |
| `k8sm-kube` | kube-rs 클라이언트, context 목록, 리소스 watch, 화면용 요약 모델 | 없음 |
| `k8sm-app` | GPUI 창, 화면, 상태 Entity, 비동기 작업 연결 | 있음 |

- 비동기: kube-rs는 tokio 위에서 돌고 GPUI는 자체 실행기를 쓰므로, tokio 런타임을 별도 스레드에서 띄우고 채널로 GPUI 쪽에 결과를 넘긴다.
- 설정과 데이터: `~/.k8s-manager/` 아래에 히스토리(JSONL)와 설정(TOML).
- 의존성 고정: 앱은 `gpui-kit` 하나에만 의존하고(`gpui-kit = { version = "=0.13.0", features = ["tree-sitter-yaml"] }`, dev에는 `test-support` 추가) GPUI 타입은 `gpui_kit`이 다시 내보낸 것만 쓴다. crates.io의 독립 `gpui` 크레이트는 추가하지 않는다. 0단계에서 이 버전이 빌드되지 않으면 동작하는 가장 가까운 정확한 버전으로 고정하고 문서에 기록한다. `Cargo.lock`을 커밋한다.
- 앱 상태와 뷰 분리: 앱 상태(선택, 목록 세대, 명령 패널 상태, 세션 목록)는 GPUI 뷰와 분리한 순수 Rust 상태 머신(`k8sm-core::app_state`)으로 두고, 뷰는 그 상태를 그리고 이벤트를 넘기기만 한다. 그래서 "버튼 → 미리보기 → 편집 → 실행" 흐름, 세대 처리, 화면 상태 전환, context 전환 시 세션 종료를 GPUI 없이 가짜 실행기와 가짜 watcher 이벤트로 테스트한다.
- 버전 고정: `rust-toolchain.toml`로 stable 버전을 고정하고(kube 5.x MSRV 이상), `kube`·`k8s-openapi`(Kubernetes 버전 feature 포함)는 0단계에서 정한 정확한 버전으로 고정한다.
- 채널: tokio 쪽에서 GPUI 쪽으로는 async 채널(예: `async-channel`)을 쓰고 GPUI `cx.spawn` 안에서 받는다.
- 테스트: 아래 "검증 계획" 절.

## MVP 범위와 성공 기준

MVP는 "kind 클러스터에서 nginx를 배포하고, 늘리고, 노출하고, 로그를 보고, 지우는" 한 바퀴를 앱으로 끝까지 할 수 있고, 그 과정의 모든 명령을 볼 수 있는 상태다. P0 항목이 MVP 범위다.

MVP에서 빼는 것: exec, ConfigMap·Secret, 연습 모드, NKS 전용 기능, Windows·Linux 빌드.

성공 기준
- kind 클러스터에서 위 한 바퀴 시나리오를 앱만으로 5분 안에 완료할 수 있다.
- 모든 변경 작업이 실행 전에 명령을 보여주고, 실행 결과(stdout·stderr·종료 코드)를 그대로 보여준다.
- 화면에서 복사한 완전한 형태 명령을 터미널에 붙여넣으면 같은 결과가 나온다(10개 대표 명령으로 확인). 터미널 기준을 앱 선택과 맞춘 상태에서는 짧은 형태도 같은 결과가 나온다.
- Pod 상태 변화가 2초 안에 화면에 반영된다.
- 명령 히스토리가 앱을 다시 켜도 남아 있다.
- 명령 빌더가 만든 모든 argv는 "표시 문자열 → 셸 분할 → argv" 왕복이 일치한다(속성 테스트).
- 편집된 명령의 `--context`가 앱 선택과 다르면 실행이 막힌다(단위 테스트).

학습 목표 측정(MVP 관문 아님): MVP를 2주 쓴 뒤 히스토리 명령 절반 이상을 앱 없이 터미널에서 칠 수 있는지 사용자가 스스로 확인한다.

## 로드맵

- 0단계 기술 검증 (약 1주): GPUI 창 + kube-rs Pod 목록 + kubectl 실행 결과 표시. gpui-kit `test-support`의 headless 테스트 창이 Linux 컨테이너에서 도는지 확인(안 되면 앱 상태 머신 테스트만으로 앱 흐름을 검증하고 그 사실을 기록). gpui-kit 위젯 확인표(데이터 테이블, 텍스트 입력, 선택 상자, 탭, YAML 하이라이트 코드 에디터) 작성, 크레이트 구조 확정. 에이전트 관문: Linux에서 워크스페이스 빌드·테스트·clippy 통과. 사람 관문: macOS에서 창이 뜨고 kind Pod 목록이 보임.
- 1단계 MVP (약 3~4주): P0. 에이전트 관문: 검증 계획의 자동 테스트 통과. 사람 관문: macOS 체크리스트(성공 기준) 통과.
- 2단계 학습 강화 (약 2~3주): P1. 관문: 히스토리 명령 절반 이상을 직접 입력 가능.
- 3단계 확장: P2.

## 리스크와 열린 질문

| 리스크 | 영향 | 대응 |
| --- | --- | --- |
| GPUI 문서와 기본 위젯 부족, gpui-component가 매주 깨지는 변경을 냄 | 화면 개발 속도 저하, 업데이트 시 컴파일 실패 | 0단계 위젯 확인표, 정확한 버전 고정, Cargo.lock 커밋, 업데이트는 별도 작업으로만 |
| kube-rs 화면과 kubectl 출력 차이 | 혼란 | "kubectl로 다시 보기" 버튼 |
| kubectl, Docker, kind 미설치 | 첫 실행에서 막힘 | 시작 화면에서 검사하고 설치 명령 표시 |
| NKS 실제 클러스터에 실수로 위험 작업 | 운영 데이터 손실 | "실행 규칙과 안전" 절의 최종 argv 검사 |
| Finder로 실행한 .app은 셸 PATH를 물려받지 않음 | kubectl·kind·ncp-iam-authenticator를 못 찾음 | 시작 시 tokio 런타임과 스레드를 만들기 전에 로그인 셸(`$SHELL -lc 'printf %s "$PATH"'`)에서 받은 PATH를 프로세스 환경에 적용하고, 설정 파일에서 kubectl 경로를 직접 지정할 수 있게 함. NKS 인증 키는 `~/.ncloud/configure` 사용을 안내 |
| NKS 인증은 ncp-iam-authenticator와 API 키 필요 | 연결 복잡 | MVP는 kind만 보장 |

열린 질문
- UI 언어: MVP는 한국어 고정. 영어 전환은 필요해지면 결정한다.

닫힌 질문: Docker 런타임 종류는 묻지 않고 `docker info` 성공 여부만 본다. 히스토리는 아래 레코드 형식의 JSONL로 정했다.

## 실행 규칙과 안전

### context와 namespace
- 터미널 기준 표시: 상단 바에 "터미널 기준: <kubeconfig current-context>/<그 context의 기본 namespace>"를 함께 보여준다. 앱 선택과 다르면 경고색으로 표시하고, 맞추는 명령(`kubectl config use-context <ctx>`, `kubectl config set-context --current --namespace=<ns>`)을 복사할 수 있게 한다. `kind create cluster`가 current-context를 바꾸므로 이 표시는 kubeconfig 파일 변경을 감시해 갱신한다.
- 짧은 형태 복사: 터미널 기준과 앱 선택이 다를 때 짧은 형태를 복사하면 "터미널에서는 <터미널 기준>에서 실행됩니다"라는 경고와 맞추는 명령을 함께 보여준다. 대상이 원격이고 변경 명령이면 짧은 형태 복사를 막고 완전한 형태만 허용한다.
- 앱의 context 전환은 앱 내부 선택이다. `~/.kube/config`의 current-context를 바꾸지 않는다. `kubectl config use-context`는 사용자가 명령 패널에서 직접 실행할 때만 돈다.
- 실행기는 항상 앱이 선택한 `--context <ctx>`를 argv에 넣고, namespace가 있는 리소스에는 `-n <ns>`를 넣는다. 미리보기와 히스토리에는 이 완전한 형태를 보여준다. 짧은 형태(`--context`, `-n` 생략)는 학습용 복사 버튼 전용이다.
- 로컬 클러스터 판정: context 이름이 `kind-`로 시작하고 cluster server 주소의 호스트가 `127.0.0.1` 또는 `localhost`일 때만 로컬이다. 그 외는 원격으로 보고 상단 바를 경고색으로 칠한다.

### 실행 허용 규칙(최종 argv 기준)
편집 여부와 관계없이 실행 직전의 최종 argv를 파싱해 검사한다.
1. 셸 메타문자(`|`, `>`, `<`, `;`, `&`, `$(`, 백틱, `~`로 시작하는 인자, `$VAR`)가 있으면 거부한다. 메시지: "이 앱은 셸을 거치지 않고 실행합니다. 파이프와 리다이렉트는 터미널에서 실행하세요."
2. 첫 단어는 `kubectl`이어야 한다. 예외: 시작 화면의 `kind create cluster --name <n>`과 `kind delete cluster --name <n>` 버튼(그 화면에서만).
3. `--context`(`--context=x` 형태 포함)가 없으면 앱 선택 값을 삽입하고, 삽입된 최종 명령을 미리보기에 다시 보여준 뒤 실행한다. 값이 앱 선택과 다르면 막는다. 대상을 바꾸는 플래그 `--kubeconfig`, `--server`/`-s`, `--cluster`, `--user`, `--token`, `--as`, `--as-group`, `--as-uid`, `--username`, `--password`, `--insecure-skip-tls-verify`, `--certificate-authority`, `--client-key`, `--client-certificate`는 거부한다. 실행기는 `KUBECONFIG` 환경변수를 앱이 읽은 kubeconfig 경로로 명시적으로 고정하고, `KUBERC=off`로 kuberc의 alias·기본 옵션을 끄며(`--kuberc` 플래그도 거부), stdin은 null로 둔다.
4. 분류는 허용 목록 방식이다. 6번의 읽기 전용 명령이 아니면 모두 변경 명령으로 본다. 원격 context의 변경 명령은 대상 이름을 다시 입력해야 실행되고, 대상이 셀렉터(`-l`), `--all`, `-A`, 파일(`-f`)이면 context 이름을 다시 입력한다. 로컬에서는 미리보기 확인만 거친다.
4-1. 대화형·무한 실행 동사 `edit`, `exec`, `attach`, `proxy`, `debug`, `-w`/`--watch`가 붙은 명령, `logs -f`는 명령 패널에서 거부하고 "터미널에서 실행하세요"라고 알린다(P1의 exec는 별도 기능으로 다룬다). `port-forward`는 항상 세션으로 실행한다. kubectl 플러그인(알려진 하위 명령이 아닌 첫 인자)은 거부한다.
5. `default`와 `kube-*` namespace 삭제는 어느 context에서도 거부한다. `ns`/`namespace`/`namespaces` 별칭, `ns/default` 형태, 한 명령의 여러 이름을 모두 정규화해 검사한다.
5-1. `-n`은 argv에 `-n`, `--namespace`, `-A`/`--all-namespaces`, `-f`가 없을 때만 넣는다. 단 YAML 편집기의 매니페스트는 저장할 때 namespace가 비어 있는 namespaced 리소스에 `metadata.namespace: <선택 ns>`를 채워 넣는다. 그리고 넣었으면 최종 명령을 다시 보여준 뒤 실행한다. cluster 범위 리소스(namespace, node 등)에는 넣지 않는다.
6. 읽기 전용 kubectl(`get`, `describe`, `diff`, `logs`(-f 없이), `top`, `rollout status`, `rollout history`, `version`, `config get-contexts`, `config current-context`, `config view`, `api-resources`, `api-versions`, `explain`, `auth can-i`, `cluster-info`)은 확인 없이 실행해도 된다. 상세 탭은 `kubectl describe` 실행 원문을 보여준다.

### 실행 모델: 단발 실행과 세션
- 단발 실행: 끝나는 명령. stdout·stderr를 최대 1 MiB까지 모으고 종료 코드를 표시한다. 실행 중에는 경과 시간과 취소 버튼을 보여준다. 시간 제한은 명령별 표를 따르고, 초과 시 프로세스를 kill하고 "시간 초과"로 표시한다.

| 명령 | 시간 제한 |
| --- | --- |
| `kind create cluster`, `kind delete cluster` | 10분 (진행 출력 줄 단위 표시, 실패·취소 시 `kind delete cluster --name <n>`으로 정리하라는 안내와 버튼) |
| `delete ns`, `delete`에 `--wait` 기본 동작이 걸리는 명령 | 120초 |
| `rollout status` (`--timeout=60s`를 붙임) | 70초 |
| 그 외 | 60초 |
- 세션: `kubectl port-forward`처럼 끝나지 않는 명령. 활성 세션 목록(사이드바 아래)과 중지 버튼을 둔다. 시작 전에 로컬 포트 점유를 검사하고, 출력은 줄 단위로 최근 500줄만 보관한다. 앱 종료 시와 context 전환 시 모든 세션 프로세스를 kill한다.
- `kubectl get -w`와 `kubectl logs -f`는 실행하지 않는다. 목록은 kube-rs watcher가, 로그는 kube-rs log stream이 맡고, 화면에는 동등 명령만 보여준다.

### YAML 편집기
- 편집 내용은 `~/.k8s-manager/manifests/<context>/<namespace>/<kind>-<name>.yaml`(각 이름은 `[A-Za-z0-9._-]` 외 문자를 `_`로 바꿈)에 저장하고, 그 경로로 `kubectl diff -f`와 `kubectl apply -f`를 실행한다. argv와 표시에는 홈 디렉터리를 펼친 절대 경로를 쓴다(`~`를 쓰지 않음). 미리보기의 경로는 실제 파일이므로 복사해 터미널에서 그대로 실행할 수 있다.
- 기존 리소스를 불러올 때 제거하는 필드: `metadata.managedFields`, `metadata.resourceVersion`, `metadata.uid`, `metadata.creationTimestamp`, `metadata.generation`, `metadata.selfLink`, `metadata.annotations["kubectl.kubernetes.io/last-applied-configuration"]`, `status`.
- `kubectl diff` 종료 코드: 0은 "차이 없음", 1은 "차이 있음"(정상), 2 이상은 오류.

### 감시자 수명과 화면 상태
- watcher는 (context, namespace, 리소스 종류) 단위 tokio 태스크이며 abort handle을 갖는다. 선택이 바뀌면 이전 태스크를 abort하고 세대 번호를 올린다. GPUI 쪽은 현재 세대가 아닌 메시지를 버린다.
- 목록 화면 상태 다섯 가지: 로딩("불러오는 중"), 정상, 빈 목록("이 namespace에 Pod가 없습니다"), 연결 실패(오류 원문 + "마지막 갱신 n초 전" 표시, 목록은 흐리게), 권한 없음(403 원문). watcher가 오류를 연속 3회 내면 연결 실패 상태로 바꾼다.

### 히스토리 레코드(JSONL, `~/.k8s-manager/history.jsonl`)
`{ "ts": RFC3339, "context", "namespace", "argv": [..], "display": "..", "edited": bool, "exit_code": i32|null, "duration_ms", "stdout_head": 최대 4 KiB, "stderr_head": 최대 4 KiB }`. `create secret`의 `--from-literal=k=v` 값은 저장과 표시 모두 `k=****`로 가리고, 가린 레코드는 재실행 버튼을 비활성화한다(복사만 가능, 가림 상태로). `get secret`과 `config view`의 stdout은 히스토리에 저장하지 않는다.

## 검증 계획

### 에이전트 관문(Linux 컨테이너, 자동)
- 빌드 준비: Linux에서 GPUI를 빌드하는 데 필요한 개발 패키지(xkbcommon, xcb, wayland, fontconfig, freetype, vulkan 등)를 설치하는 스크립트 `script/setup-linux.sh`를 둔다. Linux는 배포하지 않지만 CI와 에이전트 검증용으로 빌드를 유지한다.
- `cargo build --workspace`(앱 포함), `cargo test --workspace`, `cargo clippy --workspace -- -D warnings` 통과.
- `k8sm-core` 단위 테스트: 명령 빌더 출력, 표시 문자열과 argv 왕복(속성 테스트), 실행 허용 규칙, 시크릿 가림, YAML 필드 제거, diff 종료 코드 해석, 로컬 판정.
- 앱 상태 머신 테스트(`k8sm-core::app_state`): 버튼을 누르면 실행되지 않고 미리보기만 생긴다, 편집한 문자열이 실행기에 그대로 전달된다, `--context` 없는 편집 명령은 삽입 후 재확인을 요구한다, 원격 context 변경 명령은 재입력 전 실행되지 않는다, 세대가 바뀌면 이전 메시지를 버린다, watcher 오류 3회면 연결 실패 상태가 된다, context 전환 시 모든 세션이 종료된다.
- GPUI 뷰 테스트: 0단계에서 headless 테스트 창이 동작하면 명령 패널의 미리보기 → 실행 흐름 하나를 뷰 수준에서도 테스트한다.
- 실행기 테스트: 가짜 kubectl 스크립트를 PATH 앞에 두고 단발 실행(종료 코드, 시간 초과, 출력 상한)과 세션(시작·중지·kill)을 검증.
- kind 통합 테스트: `K8SM_KIND_TESTS=1`일 때만 실행. dockerd를 띄우고 kind·kubectl을 설치할 수 있는 환경에서 MVP 한 바퀴 시나리오를 kubectl 실행기와 kube-rs watcher로 자동 검증한다. 환경이 안 되면 건너뛴 사실을 보고한다.

### 사람 관문(macOS, 체크리스트)
- 전제: Xcode 설치와 `sudo xcode-select --switch /Applications/Xcode.app` (GPUI의 Metal 셰이더 컴파일에 필요).
- `cargo run -p k8sm-app`으로 창이 뜬다.
- MVP 성공 기준의 사람 확인 항목(5분 한 바퀴, 복사 명령 10개 터미널 일치, Pod 상태 2초 반영).

<p align="center"><img src="assets/brand/icon.svg" width="112" alt=""></p>

<h1 align="center">아기사슴</h1>

<p align="center">
윈도우, 맥, 리눅스에서 쓰는 무료 압축 프로그램이에요.<br>
거의 모든 압축 파일을 열고, 많이 쓰는 형식으로 압축하고,<br>
알집의 ALZ와 EGG도 풀기와 만들기를 모두 할 수 있어요.
</p>

<p align="center">
<a href="https://github.com/gcjjyy/babydeer/releases/latest">내려받기</a> |
<a href="#macos-화면">macOS 화면</a> |
<a href="docs/CLI.md">명령줄</a> |
<a href="docs/agent-guide.md">AI 에이전트용 안내</a> |
<a href="README.md">English (Baby Deer)</a>
</p>

[![맥에서 아기사슴을 열면 최근에 연 ZIP, 7z, EGG, ALZ, TAR.GZ 파일이 보여요](docs/images/macos/ko/start.webp)](docs/images/macos/ko/start.webp)

**맥에서는 [Homebrew](https://brew.sh/ko/)로 바로 설치할 수 있어요.**

```sh
brew tap gcjjyy/tap
brew install --cask gcjjyy/tap/babydeer
```

윈도우와 리눅스, 맥용 디스크 이미지(DMG)는 [내려받기](#내려받기)에 있어요.

## macOS 화면

**압축을 풀기 전에 사진부터 골라요.** 색상 띠 아래에서 **이미지**를 누르고 **사진** 보기로 바꾸면 여러 폴더의 사진이 한곳에 모여요. 마음에 드는 사진만 골라서 풀 수 있어요.

[![국립공원 세 곳에서 찍은 사진 15장과 선택한 티턴 산맥의 일출 사진](docs/images/macos/ko/pictures.webp)](docs/images/macos/ko/pictures.webp)

### 미리 보기와 검색

압축 파일 안에서 사진과 영상을 보고 음악을 들어요. 이름, 날짜, 크기, 내용으로 파일을 찾고 PDF와 오피스 문서의 글도 미리 읽을 수 있어요.

<p align="center">
  <a href="docs/images/macos/ko/archive.webp"><img src="docs/images/macos/ko/archive.webp" width="49%" alt="파일 종류별 용량과 셔번 호수 사진 미리 보기"></a>
  <a href="docs/images/macos/ko/search.webp"><img src="docs/images/macos/ko/search.webp" width="49%" alt="9월 12일부터 14일까지 수정한 1~2MB 파일 9개를 찾은 결과"></a>
</p>

### Finder에서 바로 압축 풀기

압축 파일을 오른쪽 클릭하고 **빠른 동작**이나 **서비스**를 열어요.
**여기에 풀기**는 현재 폴더에 바로 풀고, **알아서 풀기**는 필요한 경우에만 새 폴더를 만들어요.
저장할 위치를 직접 고르려면 **다른 폴더에 풀기…**를 누르세요.

[![Finder에서 국립공원 여행.zip을 선택하고 빠른 동작을 열면 아기사슴 메뉴 6개가 보여요](docs/images/macos/finder.webp)](docs/images/macos/finder.webp)

### 파일 이름까지 암호로 보호하기

7z를 고르고 암호를 입력한 뒤 **파일 이름도 숨기기**를 켜 두세요. 압축 파일을 열 때 암호를 입력해야 파일 목록이 보여요.

<p align="center">
  <a href="docs/images/macos/ko/create.webp"><img src="docs/images/macos/ko/create.webp" width="49%" alt="국립공원 여행.7z를 만들 때 파일 이름도 숨기도록 설정한 화면"></a>
  <a href="docs/images/macos/ko/locked.webp"><img src="docs/images/macos/ko/locked.webp" width="49%" alt="국립공원 여행.7z의 파일 목록을 열기 위한 암호 입력 화면"></a>
</p>

### 여러 압축 파일을 한 번에 풀거나 변환하기

압축 파일을 여러 개 끌어다 놓고 **모두 풀기**를 누르세요. **모두 변환**을 고르면 EGG, TAR.GZ, ALZ, 7z 파일을 각각 ZIP으로 바꿀 수 있어요.

<p align="center">
  <a href="docs/images/macos/ko/batch.webp"><img src="docs/images/macos/ko/batch.webp" width="49%" alt="압축 파일 네 개를 열어 풀기, 대기열 추가, 변환 중에서 고르는 화면"></a>
  <a href="docs/images/macos/ko/convert.webp"><img src="docs/images/macos/ko/convert.webp" width="49%" alt="선택한 압축 파일 네 개를 ZIP으로 변환하는 화면"></a>
</p>

### 작업 결과와 체크섬 확인하기

작업 대기열에서 압축을 푼 파일을 확인하고 실패한 작업만 다시 시도할 수 있어요. 내려받은 파일을 확인하려면 배포처에서 제공한 체크섬을 붙여 넣으세요. 값이 일치하는 파일을 표시해 줘요.

<p align="center">
  <a href="docs/images/macos/ko/finished.webp"><img src="docs/images/macos/ko/finished.webp" width="49%" alt="압축 파일 네 개에서 파일 12개를 푼 작업 기록"></a>
  <a href="docs/images/macos/ko/hash.webp"><img src="docs/images/macos/ko/hash.webp" width="49%" alt="입력한 SHA-256 체크섬과 일치하는 글레이셔 사진.egg 파일"></a>
</p>

예제 사진은 [미국 국립공원관리청의 David Restivo](https://npgallery.nps.gov/SearchResults/albumid/D46EE835-1DD8-B71B-0B6ECE170829F39F)가 촬영했어요.

[첫 실행 화면](docs/images/setup-ko-light.webp) · [압축 풀기 진행 화면](docs/images/progress-ko-light.webp) · [Finder 압축 풀기 창](docs/images/task-ko-light.webp) · [파일 아이콘 모음](docs/images/file-icons.webp)

## 그 밖의 기능

* **옛날 파일 이름도 깨지지 않아요.** 한국, 일본, 중국, 동유럽의 오래된 압축 파일에는 이름을 어떤
  인코딩으로 적었는지가 없는 경우가 많아요. 아기사슴은 모든 이름을 함께 살펴 알아내고, 틀렸을 때는
  직접 고를 수 있어요.
* **압축 파일을 바로 고칠 수 있어요.** 파일을 더하고, 지우고, 이름을 바꾸고, 암호를 걸거나 바꾸고,
  다른 형식으로 변환하고, 나누고 합치고, 망가진 파일을 복구해요.
* **새 폴더에 따로 풀면** 기존 파일과 섞이지 않아요.
* **내 파일을 조심스럽게 다뤄요.** 묻지 않고 덮어쓰지 않아요. 고른 폴더 밖에는 아무것도 만들지
  않아요. 새 압축 파일이 완성된 뒤에만 옛 파일을 바꿔요. 인터넷에서 받은 파일이라는 표시도 그대로
  남겨요.
* **시스템에 자연스럽게 녹아들어요.** 더블 클릭, 오른쪽 클릭 메뉴, 끌어다 놓기를 모두 쓸 수 있어요.
  처음 켤 때 짧은 질문 여섯 개에 답하면 준비가 끝나고, 모든 압축 파일을 한 번에 연결할 수 있어요.
* **터미널에서도 똑같이 동작하고**, 다른 프로그램에는 JSON으로 답해요.
* 광고도, 가입도 없어요. 직접 업데이트를 확인하거나 시작할 때 확인하도록 설정한 경우에만 GitHub에 접속해요.

## 내려받기

| 시스템 | 파일 |
|---|---|
| 윈도우 10, 11 | `BabyDeer_x.y.z_x64-setup.exe`, `…_arm64-setup.exe` |
| macOS 13.3 이상 | `BabyDeer_x.y.z_universal.dmg` |
| 리눅스 | x86-64와 ARM64용 `.deb`, `.rpm`, `.AppImage` |
| 명령줄 프로그램만 | `babydeer-x.y.z-<시스템>.zip` 또는 `.tar.gz` |

모두 [최신 릴리스 페이지](https://github.com/gcjjyy/babydeer/releases/latest)에 있어요.

**자동 업데이트**를 쓰려면 **설정 > 정보**에서 시작할 때 업데이트 확인을 켜고,
그 아래의 자동 설치도 켜세요. 둘 다 처음에는 꺼져 있어요. 시작 화면에서 새 버전의
서명을 확인한 뒤 10초 동안 취소할 수 있어요. 작업을 시작하거나 다른 화면으로
이동하면 설치를 미뤄요. 설치할 때 운영체제에서 권한을 요청할 수 있어요.

맥에서는 `brew install --cask gcjjyy/tap/babydeer`로 [통합 Homebrew tap](https://github.com/gcjjyy/homebrew-tap)에서
앱과 명령줄 프로그램을 함께 설치할 수 있어요.

기존 개별 탭에서 설치한 경우 [통합 탭 이전 안내](https://github.com/gcjjyy/homebrew-tap#move-from-an-older-tap--기존-탭에서-옮기기)를 한 번 따라 주세요.

[Finder 빠른 동작](#finder에서-바로-압축-풀기)을 쓰려면 아기사슴을 응용 프로그램 폴더에 넣고
아기사슴의 **설정 > 오른쪽 메뉴**에서 사용할 항목을 켜세요.
Finder에서 압축 파일을 선택하고 스페이스 바를 누르면 미리 볼 수 있어요.

터미널에서는 `man babydeer`로 도움말을 열 수 있어요. zsh·bash·fish 자동 완성도 함께 설치돼요.
Homebrew로 설치했다면 `brew upgrade --cask gcjjyy/tap/babydeer`로 업데이트하세요.

> **아직 유료 인증서로 서명하지 않아서** 처음 실행할 때 경고가 나와요. 윈도우에서는 *추가 정보*를
> 누르고 *실행*을 고르세요. (스마트 앱 컨트롤이 켜져 있으면 윈도우가 이런 프로그램을 모두 막아요.)
> 맥에서는 한 번 열어 본 뒤 *시스템 설정 > 개인정보 보호 및 보안*에서 *그래도 열기*를 누르세요.
> 받은 파일이 이 소스 코드로 공개된 과정에서 만들어졌는지는 이렇게 확인할 수 있어요:
> `gh attestation verify <파일> --repo gcjjyy/babydeer`

## 지원하는 형식

| | 만들기, 고치기, 풀기 | 풀기 |
|---|---|---|
| 많이 쓰는 형식 | **ZIP**, ZIPX, **7z**, **EGG**, **ALZ** | **RAR** (1.3부터 7까지) |
| 리눅스와 맥 | **TAR**, 그리고 GZ, XZ, ZST, BZ2, LZ4, LZ, LZMA, BR, Z로 압축한 TAR와 낱개 파일 | CPIO, AR |
| 패키지와 문서 | JAR, CBZ. APK, DOCX, EPUB처럼 속이 ZIP인 파일은 고칠 수도 있어요 | DEB, RPM, PKG, XIP, XAR, ASAR, NSIS로 만든 설치 파일 |
| 윈도우 | CAB(만들기와 열기) | MSI, WIM, SWM, ESD, CHM, 옛 오피스 파일 |
| 디스크 이미지 | **ISO**(만들기와 열기) | UDF, [분할 ISO·UDF(I00)](docs/CLI.md#extract), [비압축 CDSpace LCD](docs/formats/lcd.md), BIN/CUE, IMG/CCD, MDF/MDS, 단독 BIN·MDF 데이터 이미지, NRG, ISZ, DAA, 고정·동적 VHD, **DMG**, FAT·exFAT·HFS+·APFS 이미지, SquashFS, AppImage, snap |
| 오래됐거나 드문 형식 | LZH(LHA), ZPAQ | ARJ, PMA, ACE, ARC, PAK, ZOO, BH, PEA, HA |
| 낱개 파일 | | UUE(UU 인코딩한 `.enc` 첨부 파일 포함), XXE, Base64, MIME 메일의 첨부 파일, yEnc, BinHex, AES Crypt로 암호화한 파일 |

암호(AES, LEA, 옛 방식인 ZipCrypto), 분할 압축, 자동 풀림 파일은 형식마다 지원 범위가 달라요.
RAR 1.x와 2.x도 원래 암호를 입력하면 풀 수 있어요. RAR 2~4와 일부 작은 RAR 5 파일은
[복구](docs/CLI.md#repair)할 때 보관 파일에 들어 있는 복구 레코드를 사용할 수 있어요.
ZIPX 안에서 packMP3(MPEG-1 Layer III), WinZip JPEG(순차 방식), 무손실 WavPack(RIFF/WAVE)으로
압축한 파일도 풀 수 있어요. [호환성 검사 결과](docs/INTEROP.md#zip-and-zipx)에서 지원 범위를 확인할 수 있어요.
ZIP, 7z, EGG, ALZ는 압축 프로그램 없이도 풀리는
[윈도우 실행 파일](docs/SFX.md)로 만들 수도 있어요.

`babydeer formats`를 실행하면 압축 방식, 암호 방식, 옵션까지 모두 볼 수 있어요.

RAR은 풀기만 할 수 있어요. RAR의 라이선스가 다른 프로그램이 RAR을 만드는 것을 허락하지 않기
때문이에요. EGG의 압축 방식 중 AZO는 풀 수는 있지만 그 방식으로 압축하지는 않아요. 압축하는 방법에
2029년까지 유효한 한국 특허가 있어요.

### ALZ와 EGG에 대해

아기사슴은 공개된 설명과 압축 파일 실험만으로 두 형식을 읽고 써요. 이스트소프트의 코드는 들어 있지
않아요. 형식의 구조는 [docs/formats](docs/formats)에 정리했어요. EGG, ALZ, 알집은 이스트소프트의
이름이고, 아기사슴은 이스트소프트와 관계가 없어요.

이스트소프트는 EGG 형식과 모듈이 자사의 자산이고, 상업적으로 쓰려면 승인을 받아야 하며, 모듈에 든
알고리즘을 EGG 압축 기능 개발에 쓰면 안 된다고 [밝히고 있어요](https://altools.co.kr/service/FAQ?no=262).
아기사슴에는 그 모듈이 전혀 들어 있지 않아요. EGG를 상업적으로 쓰려면 먼저 그 내용을 읽고 직접
판단해 주세요.

## 명령줄

```console
$ babydeer extract photos.zip
$ babydeer create backup.7z Documents Pictures --password-stdin --encrypt-names
$ babydeer list old.alz
$ babydeer convert old.alz new.zip
```

`babydeer` 명령은 처음 설정의 마지막 질문에서 모든 터미널에 등록할 수 있어요. 전체 설명은
[docs/CLI.md](docs/CLI.md)에 있어요(영어).

### AI 에이전트와 스크립트에서 쓰기

* `babydeer guide`는 언어 모델을 위해 쓴 한 쪽짜리 안내서예요.
* `--json`을 붙이면 명령마다 JSON 문서 하나로 답해요. 오류에는 변하지 않는 코드와 해결 방법이
  들어 있어요. `babydeer schema`는 모든 명령과 출력의 구조를 알려 줘요.
* 터미널이 아니면 아무것도 묻지 않고, 시키지 않으면 아무것도 덮어쓰지 않아요.
* 압축 파일 안의 이름에 숨은 문자가 있으면 그대로 드러내 보여 줘서 속지 않아요.

AI 비서에게 알려 주려면 지시문에 이 한 줄을 넣으세요.

> Use the command `babydeer` for archives. Run `babydeer guide` first: it explains the command
> on one page.

[`skills/babydeer`](skills/babydeer)에는 같은 내용이 스킬로 들어 있어요.

## 언어

창과 메뉴, 명령줄 모두 아래 언어로 쓸 수 있어요. 원문은 영어와 한국어예요. 다른 언어에서 어색한
표현을 찾으면 알려 주세요.

English, 한국어, 日本語, 简体中文, 繁體中文, Deutsch, Español, Français, Italiano, Português (Brasil),
Polski, Türkçe, Русский, Українська, Tiếng Việt, Bahasa Indonesia

프로그래밍을 몰라도 새 언어를 더할 수 있어요: [docs/TRANSLATING.md](docs/TRANSLATING.md) (영어)

## 직접 빌드하기

[Rust](https://rustup.rs)와 Node.js 22 이상이 필요해요. 리눅스에서는
`libwebkit2gtk-4.1-dev librsvg2-dev build-essential pkg-config` 패키지도 설치하세요.

```sh
cargo build --release -p babydeer-cli      # 명령줄 프로그램
cd apps/desktop
npm ci
npm run tauri build                       # 데스크톱 앱과 설치 파일
```

프로젝트의 구성은 [CONTRIBUTING.md](CONTRIBUTING.md)에, 동작 원리는
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)에 있어요.

## 보안

압축 파일은 모르는 사람에게서 오는 경우가 많아요. 아기사슴은 압축 파일을 읽는 부분을 `unsafe` 없는
Rust로 만들었고, 이 부분은 디스크에 직접 손댈 수 없어요. 무엇을 어디에 쓸지는 한 곳에서만
정해요. 아기사슴이 지키는 약속과 취약점을 알리는 방법은 [SECURITY.md](SECURITY.md)에 있어요.

## 라이선스

[MIT](LICENSE)예요. 다른 자유 소프트웨어에서 옮겨 온 부분은
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)에 밝혔어요. 함께 쓰는 모든 라이브러리의
라이선스는 내려받는 파일에 들어 있어요.

아기사슴은 반디집이나 알집을 만든 회사와 관계없는 독립 프로젝트예요. 두 프로그램의 코드는
들어 있지 않아요. [호환성 검사 결과](docs/INTEROP.md)도 볼 수 있어요.

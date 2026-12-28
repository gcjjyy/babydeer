/** The archives of the made-up computer, by the name used in the URL. */
import { MB, GB, KB, file, photos, readings, sourceTree, type Entry } from "./entries";
import type { Problem } from "../types";

export interface MockArchive {
  name: string;
  folder: "downloads" | "documents" | "desktop";
  format: string;
  formatName: string;
  methods: string[];
  entries: () => Entry[];
  solid?: boolean;
  comment?: string;
  /** Names are stored in this encoding, which is not written in the archive. */
  encoding?: string;
  password?: string;
  /** Without the password not even the names can be read. */
  hidesNames?: boolean;
  readOnly?: boolean;
  warnings?: Problem[];
  /** Opening it fails with this problem. */
  broken?: Problem;
  /** Path of this one in another archive, which is in `folder`; `name` is not part of it. */
  inside?: string[];
}

const ZIP = { format: "zip", formatName: "ZIP", methods: ["Deflate"] };
const SEVEN = { format: "7z", formatName: "7z", methods: ["LZMA2"], solid: true };

export function archives(language: string): Record<string, MockArchive> {
  const korean = language === "ko";
  const say = (en: string, ko: string) => (korean ? ko : en);

  return {
    photos: {
      ...ZIP,
      name: say("Jeju trip.zip", "제주 여행.zip"),
      folder: "downloads",
      comment: say(
        "Photos of our three days on Jeju, 14 to 16 May. The panorama is the best one.",
        "5월 14일부터 16일까지 제주에서 찍은 사진이에요. 파노라마가 제일 잘 나왔어요.",
      ),
      entries: () => [
        ...photos(say("Day 1 Seongsan", "1일차 성산일출봉"), {
          first: 2031,
          count: 34,
          day: "2026-05-14",
          video: [9],
        }),
        ...photos(say("Day 2 Hallasan", "2일차 한라산"), {
          first: 2071,
          count: 52,
          day: "2026-05-15",
          video: [12],
        }),
        ...photos(say("Day 3 Udo", "3일차 우도"), {
          first: 2130,
          count: 38,
          day: "2026-05-16",
          video: [30],
        }),
        file(say("Boarding passes.pdf", "탑승권.pdf"), 1.24 * MB, "2026-05-02T11:32"),
        file(say("Hotel booking.pdf", "숙소 예약 확인서.pdf"), 384 * KB, "2026-04-21T20:05"),
        file(say("Itinerary.docx", "여행 일정.docx"), 48 * KB, "2026-05-12T22:41"),
        file(say("Budget.xlsx", "여행 경비.xlsx"), 21 * KB, "2026-05-18T19:20"),
        file(say("Packing list.txt", "준비물.txt"), 612, "2026-05-13T23:02"),
        file(
          say(
            "Panorama from the summit of Hallasan, stitched together from fourteen pictures_0231.jpg",
            "한라산 정상에서 찍은 사진 열네 장을 이어 붙인 파노라마_0231.jpg",
          ),
          28.6 * MB,
          "2026-05-17T10:14",
        ),
        file(say("Waves at night.m4a", "밤바다 파도 소리.m4a"), 8.2 * MB, "2026-05-15T23:48"),
        file(say("Road song.mp3", "드라이브 노래.mp3"), 9.6 * MB, "2026-05-16T08:30"),
        file(say("Hallasan trail.gpx", "한라산 등산로.gpx"), 312 * KB, "2026-05-15T18:42"),
      ],
    },

    // All eight kinds, none of them tiny.
    laptop: {
      ...SEVEN,
      name: say("Old laptop.7z", "예전 노트북.7z"),
      folder: "documents",
      entries: () => {
        const [docs, pictures, videos, music, projects, setup] = [
          say("Documents", "문서"),
          say("Pictures", "사진"),
          say("Videos", "동영상"),
          say("Music", "음악"),
          say("Projects", "프로젝트"),
          say("Programs", "설치 파일"),
        ];
        return [
          ...[
            "Thesis",
            "Curriculum vitae",
            "Lease contract",
            "Insurance",
            "Recipes",
            "Manual",
          ].flatMap((name, i) => [
            file(`${docs}/${name}.pdf`, (8 + i * 9) * MB, `2024-0${i + 2}-11T14:20`),
            file(`${docs}/${name}.docx`, (1 + i) * MB, `2024-0${i + 1}-09T10:05`),
          ]),
          ...photos(pictures, { first: 311, count: 96, day: "2023-08-02" }),
          ...photos(videos, { first: 12, count: 2, day: "2023-08-05", video: [0, 1] }),
          ...["Rain", "Morning train", "Harbour", "Two lamps", "Paper boats", "Night market"].map(
            (name, i) =>
              file(
                `${music}/${String(i + 1).padStart(2, "0")} ${name}.flac`,
                (24 + i * 6) * MB,
                `2022-11-0${i + 1}T18:00`,
              ),
          ),
          ...sourceTree(projects),
          file(`${projects}/dataset.json`, 130 * MB, "2024-03-02T09:00"),
          file(`${setup}/drivers.zip`, 148 * MB, "2021-05-04T12:11"),
          file(`${setup}/PaintBox Setup 4.2.exe`, 96 * MB, "2022-01-19T16:45"),
          file(`${setup}/printer.msi`, 41 * MB, "2020-10-30T08:12"),
          file(say("disk-image.vdi", "디스크 이미지.vdi"), 122 * MB, "2023-02-14T21:30"),
        ];
      },
    },

    // An archive inside of another one, which nobody has unpacked.
    inner: {
      ...ZIP,
      name: "drivers.zip",
      folder: "documents",
      inside: [say("Old laptop.7z", "예전 노트북.7z"), say("Programs", "설치 파일")],
      readOnly: true,
      entries: () => [
        file("audio/setup.exe", 38 * MB, "2020-11-02T10:12"),
        file("audio/readme.txt", 4 * KB, "2020-11-02T10:12"),
        file("graphics/setup.exe", 71 * MB, "2021-03-18T09:40"),
        file("graphics/release notes.pdf", 1.6 * MB, "2021-03-18T09:41"),
        file("wifi/install.bat", 2 * KB, "2021-01-25T16:03"),
        file("wifi/driver.sys", 9 * MB, "2021-01-25T16:01"),
        file(say("Invoice_2021.pdf.exe", "청구서_2021.pdf.exe"), 1.1 * MB, "2021-05-04T12:09"),
      ],
    },

    // One kind only.
    scans: {
      ...ZIP,
      name: say("Scans.zip", "스캔.zip"),
      folder: "documents",
      entries: () =>
        photos(say("Family album", "가족 앨범"), { first: 1, count: 64, day: "2025-09-20" }),
    },

    // One huge film next to a few kilobytes; cannot be changed.
    film: {
      format: "rar",
      formatName: "RAR 5",
      methods: ["RAR5"],
      name: say("Short film.rar", "단편 영화.rar"),
      folder: "downloads",
      readOnly: true,
      entries: () => [
        file(say("The Lighthouse Keeper.mkv", "등대지기.mkv"), 4.37 * GB, "2026-02-11T03:14"),
        file(say("The Lighthouse Keeper.srt", "등대지기.srt"), 74 * KB, "2026-02-11T03:20"),
        file(say("Poster.jpg", "포스터.jpg"), 2.1 * MB, "2026-02-10T17:55"),
        file(say("Read me.txt", "읽어 보세요.txt"), 410, "2026-02-11T03:22"),
      ],
    },

    source: {
      format: "tar.gz",
      formatName: "TAR.GZ",
      methods: ["Deflate"],
      solid: true,
      name: "paperboat-3.8.1.tar.gz",
      folder: "downloads",
      entries: () => sourceTree("paperboat-3.8.1"),
    },

    // One folder with 200 000 files.
    huge: {
      ...SEVEN,
      name: say("Sensor readings 2026.7z", "센서 기록 2026.7z"),
      folder: "documents",
      entries: () => readings(say("Readings", "측정값"), 200_000),
    },

    korean: {
      format: "egg",
      formatName: "EGG",
      methods: ["AZO", "Deflate"],
      name: "상반기 자료.egg",
      folder: "documents",
      entries: () => [
        file("거래처/거래처 목록_2026.xlsx", 212 * KB, "2026-06-28T09:41"),
        file("거래처/계약서 양식.hwpx", 86 * KB, "2026-01-08T14:02"),
        file("거래처/세금계산서 6월.pdf", 1.1 * MB, "2026-06-30T17:58"),
        file("회의록/1월 정기회의.hwp", 64 * KB, "2026-01-15T18:10"),
        file("회의록/3월 정기회의.hwp", 71 * KB, "2026-03-12T18:22"),
        file("회의록/6월 정기회의 녹음.m4a", 38 * MB, "2026-06-11T18:30"),
        ...["정면", "측면", "뒷면", "포장 상자"].map((name, i) =>
          file(`제품 사진/${name}.jpg`, (4 + i) * MB, `2026-04-0${i + 2}T11:20`),
        ),
        file("제품 소개 영상_자막 포함.mp4", 164 * MB, "2026-05-22T15:47"),
        file("제안서_최종.pptx", 18.4 * MB, "2026-06-24T21:13"),
        file("제안서_최종_수정.pptx", 18.6 * MB, "2026-06-25T02:36"),
        file("제안서_진짜최종.pptx", 18.9 * MB, "2026-06-25T08:51"),
        file("상반기 매출 정리.xlsx", 1.8 * MB, "2026-06-30T19:04"),
        file("읽어 주세요.txt", 1.4 * KB, "2026-07-01T09:00"),
      ],
    },

    japanese: {
      ...ZIP,
      name: "夏祭りの記録.zip",
      folder: "downloads",
      entries: () => [
        ...photos("写真/一日目", { first: 501, count: 18, day: "2026-07-25" }),
        ...photos("写真/二日目", { first: 540, count: 22, day: "2026-07-26", video: [3] }),
        file("プログラム.pdf", 2.2 * MB, "2026-07-18T12:00"),
        file("出店の一覧.xlsx", 64 * KB, "2026-07-20T09:30"),
        file("お囃子の録音.wav", 42 * MB, "2026-07-26T19:45"),
        file("花火のポスター.png", 6.3 * MB, "2026-06-30T16:20"),
        file("はじめに読んでください.txt", 900, "2026-07-27T10:00"),
      ],
    },

    // Made by an old program that did not say how names are encoded.
    old: {
      ...ZIP,
      name: "동창회 자료.zip",
      folder: "downloads",
      encoding: "cp949",
      entries: () => [
        file("졸업 앨범/3학년 2반 단체사진.jpg", 3.1 * MB, "2004-02-13T10:20"),
        file("졸업 앨범/수학여행 경주.jpg", 2.8 * MB, "2003-05-22T15:05"),
        file("졸업 앨범/운동회 이어달리기.jpg", 2.6 * MB, "2003-10-02T13:41"),
        file("연락처.xls", 38 * KB, "2005-11-19T20:16"),
        file("모임 안내문.hwp", 24 * KB, "2005-11-20T22:30"),
        file("찾아오시는 길.bmp", 1.4 * MB, "2005-11-20T22:42"),
        file("회비 내역.xls", 31 * KB, "2005-12-03T09:12"),
        file("교가.mp3", 3.4 * MB, "2005-11-26T17:00"),
      ],
    },

    locked: {
      ...SEVEN,
      name: say("Tax return 2025.7z", "연말정산 2025.7z"),
      folder: "documents",
      password: "moon",
      hidesNames: true,
      entries: () => [
        file(
          say("Income statement.pdf", "근로소득 원천징수영수증.pdf"),
          420 * KB,
          "2026-01-20T10:00",
        ),
        file(say("Donations.pdf", "기부금 영수증.pdf"), 180 * KB, "2026-01-18T16:30"),
        file(say("Medical bills.xlsx", "의료비 내역.xlsx"), 66 * KB, "2026-01-19T21:12"),
        file(say("Receipts.zip", "영수증 모음.zip"), 14 * MB, "2026-01-19T21:40"),
      ],
    },

    contracts: {
      ...ZIP,
      name: say("Contracts.zip", "계약서 모음.zip"),
      folder: "documents",
      password: "moon",
      entries: () => [
        file(say("Lease 2026.pdf", "임대차 계약서 2026.pdf"), 2.2 * MB, "2026-02-27T14:00"),
        file(say("Phone contract.pdf", "휴대폰 약정서.pdf"), 830 * KB, "2025-09-03T11:25"),
        file(say("Employment.docx", "근로 계약서.docx"), 92 * KB, "2024-03-04T09:00"),
        file(say("Signature.png", "서명.png"), 210 * KB, "2024-03-04T09:12"),
      ],
    },

    damaged: {
      ...ZIP,
      name: say("Backup 2019.zip", "백업 2019.zip"),
      folder: "downloads",
      warnings: [
        {
          code: "corrupt_archive",
          message: "central directory does not match local headers at offset 18432771",
          path: null,
        },
      ],
      entries: () => {
        const folder = say("Pictures", "사진");
        const pictures = photos(folder, { first: 880, count: 19, day: "2019-04-06" });
        return [
          ...pictures.map((p, i) =>
            i === 7 || i === 8 ? { ...p, damaged: "checksum_mismatch" } : p,
          ),
          file(say("Accounts 2018.xlsx", "가계부 2018.xlsx"), 412 * KB, "2019-01-04T20:18"),
          file(say("Accounts 2019.xlsx", "가계부 2019.xlsx"), 388 * KB, "2019-12-30T22:51"),
          file(say("Letters.docx", "편지.docx"), 96 * KB, "2019-06-14T08:03"),
          file(say("Garden.mp4", "마당.mp4"), 212 * MB, "2019-05-05T14:30", {
            damaged: "truncated_archive",
          }),
          file(say("Notes.txt", "메모.txt"), 3.4 * KB, "2019-11-02T19:26"),
        ];
      },
    },

    empty: { ...ZIP, name: say("Empty.zip", "빈 파일.zip"), folder: "desktop", entries: () => [] },

    broken: {
      ...ZIP,
      name: say("setup-files.zip", "설치 자료.zip"),
      folder: "downloads",
      entries: () => [],
      broken: {
        code: "unknown_format",
        message: "no known signature in the first 262144 bytes",
        path: null,
      },
    },
  };
}

# Javaなど別言語から使う（FFI）

`cargo build --release`で`target/release/sss_scene_capture_lib.dll`ができる。
このDLLはC ABIの関数を公開している（`src/ffi.rs`）。

| 関数 | 役割 |
| --- | --- |
| `u64 sss_start_recording()` | 録音を始め、IDを返す。0は失敗 |
| `i32 sss_stop_recording(u64 id, i32 format, const char* path)` | IDの録音を止め、`path`に保存する。0は成功 |
| `i32 sss_capture_primary_monitor(const char* path)` | プライマリーモニターをPNGとして`path`に保存する。0は成功 |
| `u64 sss_start_video_recording(const char* video_path, i32 cursor)` | プライマリーモニターの映像とシステムサウンドを、`video_path`のMP4に録り始め、IDを返す。0は失敗 |
| `u64 sss_start_window_video_recording(i64 window, const char* video_path, i32 cursor)` | `window`のウィンドウの映像とシステムサウンドを、`video_path`のMP4に録り始め、IDを返す。0は失敗 |
| `i32 sss_capture_window(i64 window, const char* path)` | `window`のウィンドウをPNGとして`path`に保存する。0は成功 |
| `usize sss_list_windows(char* buffer, usize capacity)` | 録れるウィンドウの一覧を`buffer`に書き、必要なバイト数を返す |
| `i32 sss_crop_video(const char* source_path, u64 start_ms, u64 end_ms, const char* video_path, const char* sound_path)` | 動画の`start_ms`から`end_ms`までを、`video_path`のMP4と`sound_path`のMP3に切り出す。0は成功 |
| `i32 sss_stop_video_recording(u64 id, i32 format, const char* sound_path)` | IDの録画を止めてMP4を閉じ、サウンドを`sound_path`に保存する。0は成功 |

`format`は`0`がWAV、`1`がMP3である。`path`はUTF-8のNUL終端文字列である。
`cursor`は、マウスカーソルを動画に映すかどうかである。`0`は映さない、`1`は映す。それ以外の値では、録画を始めずに`0`を返す。

戻り値のコードは次の通り。

| コード | 意味 |
| --- | --- |
| 0 | 成功 |
| 1 | IDが無効（未知、または停止済み） |
| 2 | パスがNULL、またはUTF-8でない |
| 3 | 形式コードが不正 |
| 4 | ファイルの保存に失敗 |
| 5 | スクリーンショットの取得、または録画の終了に失敗 |
| 99 | Rust側で内部エラー（panic） |

不正な引数を渡したとき、録音も録画も止まらない。引数を直して再度停止できる。

`window`は、WindowsのHWNDの値である。`sss_list_windows`で得る。
`sss_list_windows`は、1つのウィンドウを`ハンドル（10進数）＋タブ＋タイトル＋改行`の1行として、UTF-8のNUL終端文字列で書く。
戻り値は、NULを含む必要なバイト数である。`buffer`がNULLか、`capacity`が足りないときは、何も書かない。
`sss_crop_video`は、動画をエンコードし直さない。圧縮されたままの映像と音声を、Media Foundationで新しいMP4へ写す。位置はミリ秒である。
そのため、切る位置はキーフレームに合わせる。開始位置は、`start_ms`か、その手前でいちばん近いキーフレームになる。終了位置は、`end_ms`か、その後ろでいちばん近いキーフレームになる。録画のキーフレームは30フレームごと（約0.5秒ごと）にあるので、切り出した動画は、指定より最大で約1秒長くなる。
映像が`end_ms`より前に終わる動画では、音声は`end_ms`まで写す。
MP3は、切り出した動画と同じ範囲の音声から作る。
`end_ms`が動画の長さを超えるときは、動画のラストまでを切り出す。`end_ms`が`start_ms`以下のとき、または動画を開けないときは、`4`を返す。
出力のパスに元の動画と同じパスを渡してはならない。別のファイルに書き、呼び出し側が置き換える。
この関数は、切り出しが終わるまで戻らない。

先に`sss_list_windows(NULL, 0)`で大きさを調べ、それより大きいバッファで呼び直す。ウィンドウは2回の呼び出しの間に増えることがあるので、戻り値が`capacity`を超えたら、もう一度呼ぶ。
`sss_start_window_video_recording`のIDも、`sss_stop_video_recording`で止める。

録音のIDと録画のIDは別のものである。`sss_start_video_recording`のIDは、`sss_stop_video_recording`にだけ渡せる。
MP4は、H.264（60fps、30Mbps、モニターの解像度のまま）とAACである。

Java 22以降のFFM APIから呼ぶ例。JNIやJNAは不要である。

```java
import java.lang.foreign.*;
import java.lang.invoke.MethodHandle;

public class SceneCapture {
    public static void main(String[] args) throws Throwable {
        Linker linker = Linker.nativeLinker();
        SymbolLookup lib = SymbolLookup.libraryLookup("sss_scene_capture_lib.dll", Arena.global());

        MethodHandle capture = linker.downcallHandle(
            lib.find("sss_capture_primary_monitor").orElseThrow(),
            FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.ADDRESS));
        MethodHandle start = linker.downcallHandle(
            lib.find("sss_start_recording").orElseThrow(),
            FunctionDescriptor.of(ValueLayout.JAVA_LONG));
        MethodHandle stop = linker.downcallHandle(
            lib.find("sss_stop_recording").orElseThrow(),
            FunctionDescriptor.of(ValueLayout.JAVA_INT,
                ValueLayout.JAVA_LONG, ValueLayout.JAVA_INT, ValueLayout.ADDRESS));

        try (Arena arena = Arena.ofConfined()) {
            int code = (int) capture.invokeExact(arena.allocateFrom("screen.png"));
            System.out.println("capture: " + code);

            long id = (long) start.invokeExact();
            Thread.sleep(3000);
            code = (int) stop.invokeExact(id, 1, arena.allocateFrom("sound.mp3"));
            System.out.println("stop: " + code);
        }
    }
}
```

```
java --enable-native-access=ALL-UNNAMED SceneCapture.java
```

`Arena.allocateFrom(String)`はUTF-8のNUL終端文字列を確保する。DLLはカレントディレクトリか`java.library.path`に置く。

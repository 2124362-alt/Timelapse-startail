//! 影片輸出：原始畫面交給 ffmpeg 編碼。先寫暫存檔，完成才換成正式檔名。
use crate::comet::{out_size, Comet, Params};
use crate::seq::Sequence;
use crate::{Ctl, Res};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

pub fn rate(fps: &str) -> Res<&'static str> {
    Ok(match fps {
        "23.976" => "24000/1001", "24" => "24", "25" => "25", "29.97" => "30000/1001", "30" => "30", "50" => "50",
        "59.94" => "60000/1001", "60" => "60", _ => return Err(format!("不支援的每秒張數：{fps}")),
    })
}

fn encoder(codec: &str, crf: i32, w: usize, h: usize) -> Vec<String> {
    let vf = format!("scale={w}:{h}:flags=lanczos+accurate_rnd:out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1,\
                      setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv");
    let c = "colorprim=bt709:transfer=bt709:colormatrix=bt709";
    let v = match codec {
        "h264_nvenc" => format!("-c:v h264_nvenc -preset p6 -tune hq -rc vbr -cq {} -b:v 0 -maxrate 240M -bufsize 480M -profile:v high -spatial-aq 1", crf + 3),
        "libx265" => format!("-c:v libx265 -preset medium -crf {} -tag:v hvc1 -x265-params log-level=error:pools=6:frame-threads=2:rc-lookahead=15:{c}", crf + 2),
        _ => format!("-c:v libx264 -preset medium -crf {crf} -maxrate 160M -bufsize 320M -profile:v high -threads 6 -x264-params rc-lookahead=15:{c}"),
    };
    let mut a = vec!["-vf".to_string(), vf];
    a.extend(v.split(' ').map(String::from));
    a.extend(["-movflags".into(), "+faststart".into()]);
    a
}

#[allow(clippy::too_many_arguments)]
pub fn export(q: &Sequence, c: &Comet, p: &Params, size: usize, out: &str, fps: &str, codec: &str, crf: i32, ffmpeg: &str, workers: usize, ctl: Ctl) -> Res<()> {
    let tmp = format!("{}（輸出中）.mp4", out.strip_suffix(".mp4").unwrap_or(out));
    let (w, h) = out_size(q.src, p, size);
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{}x{}", c.w, c.h),
              "-framerate", rate(fps)?, "-i", "-"]).args(encoder(codec, crf, w, h)).arg(&tmp).stdin(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000 | 0x4000);
    let mut ch = cmd.spawn().map_err(|e| format!("無法執行 ffmpeg：{e}"))?;
    #[cfg(windows)]
    crate::full_speed(std::os::windows::io::AsRawHandle::as_raw_handle(&ch) as usize);
    let (mut pipe, mut err) = (ch.stdin.take().unwrap(), ch.stderr.take().unwrap());
    let log = std::thread::spawn(move || { let mut s = vec![]; let _ = err.read_to_end(&mut s); String::from_utf8_lossy(&s).to_string() });
    let r = c.run(p.start, p.end, workers, |_| true, ctl, |i, f| {
        for _ in 0..1 + if i == p.end { p.hold } else { 0 } { ctl.check()?; pipe.write_all(&f.d).map_err(|e| format!("影片寫入失敗：{e}"))?; }
        Ok(())
    });
    drop(pipe);
    if r.is_err() { let _ = ch.kill(); }
    let st = loop {
        if ctl.check().is_err() { let _ = ch.kill(); }
        if let Some(s) = ch.try_wait().map_err(|e| e.to_string())? { break s; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let log = log.join().unwrap_or_default();
    let done = r.and_then(|_| ctl.check()).and_then(|_| if st.success() { std::fs::rename(&tmp, out).map_err(|e| e.to_string()) } else { Err(format!("ffmpeg 失敗：{log}")) });
    if done.is_err() { let _ = std::fs::remove_file(&tmp); }
    done
}

pub fn app_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}

pub fn find_ffmpeg() -> Option<String> {
    let mut v = vec![app_dir().join("ffmpeg.exe")];
    if let Some(p) = std::env::var_os("PATH") { v.extend(std::env::split_paths(&p).map(|d| d.join("ffmpeg.exe"))); }
    v.push(r"C:\Program Files\LRTimelapse 7\ffmpeg.exe".into());
    v.into_iter().find(|p| p.is_file()).map(|p| p.to_string_lossy().to_string())
}

pub fn has_nvenc(ffmpeg: &str) -> bool {
    let mut c = Command::new(ffmpeg);
    c.args(["-v", "error", "-f", "lavfi", "-i", "color=s=640x360:d=0.1", "-c:v", "h264_nvenc", "-f", "null", "-"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c.status().is_ok_and(|s| s.success())
}

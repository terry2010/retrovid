//! 3DS 浏览器能力诊断页——平台未知数的仪器化实证（v0.8.4）
//!
//! 设计动机：串流 seek/自动3D 的修复连续两版无效——根因是平台行为全黑盒：
//! 播放中页面 JS 是否存活？progressive mp4 seek 可用否？HLS VOD seek 可用否？
//! 本地无法验证，搜索无人解决——让 3DS 自己回答：
//! /diag 页跑仪器化实验，结果 XHR 回传服务器+屏幕显示（用户截图）

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 诊断资产——mp4 faststart+hls vod 各一份 10s 小样
pub struct DiagAssets {
    pub mp4: PathBuf,
    pub hls_dir: PathBuf,
}

static ASSETS: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 确保资产已生成（一次性，ffmpeg lavfi 合成；失败返回 None——诊断页报缺）
pub fn ensure_assets(ffmpeg: &Path) -> Option<DiagAssets> {
    let mut guard = ASSETS.lock().unwrap();
    if let Some(dir) = guard.as_ref() {
        return mk(dir);
    }
    // 安全临时目录（2026-12-31 审计根修）——旧实现可预测 pid 路径无所有权
    // 校验（CWE-377），且裸 .output() 对用户自定义挂死 ffmpeg 无限阻塞。
    // 统一走 secure_temp_subdir + run_capture_timeout（与 detect_libass 同纪律）
    let dir = crate::tempclean::secure_temp_subdir("retrovid-live").join("diag");
    let mp4 = dir.join("asset.mp4");
    let hls_pl = dir.join("hls").join("index.m3u8");
    if !mp4.exists() || !hls_pl.exists() {
        let _ = std::fs::create_dir_all(dir.join("hls"));
        let timeout = std::time::Duration::from_secs(30);
        // 10s 400x240 faststart mp4——3DS 兼容包线正中
        let mp4_args: Vec<String> = [
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=400x240:duration=10:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=10",
            "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-movflags", "+faststart",
            &mp4.to_string_lossy(),
        ].iter().map(|s| s.to_string()).collect();
        let ok1 = crate::ffmpeg::run_capture_timeout(&ffmpeg.to_path_buf(), &mp4_args, timeout)
            .map(|(_, _, success)| success)
            .unwrap_or(false);
        // 同款源转完整 VOD HLS（带 ENDLIST——静态 playlist 语义）
        let seg_pat = dir.join("hls").join("seg%03d.ts").to_string_lossy().to_string();
        let hls_args: Vec<String> = [
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=400x240:duration=10:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=10",
            "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
            "-force_key_frames", "expr:gte(t,n_forced*2)",
            "-c:a", "aac",
            "-f", "hls", "-hls_time", "2", "-hls_list_size", "0",
            "-hls_playlist_type", "vod",
            "-hls_segment_filename", &seg_pat,
            &hls_pl.to_string_lossy(),
        ].iter().map(|s| s.to_string()).collect();
        let ok2 = crate::ffmpeg::run_capture_timeout(&ffmpeg.to_path_buf(), &hls_args, timeout)
            .map(|(_, _, success)| success)
            .unwrap_or(false);
        if !ok1 || !ok2 {
            return None;
        }
    }
    *guard = Some(dir.clone());
    mk(&dir)
}

fn mk(dir: &Path) -> Option<DiagAssets> {
    let mp4 = dir.join("asset.mp4");
    let hls_dir = dir.join("hls");
    if mp4.exists() && hls_dir.join("index.m3u8").exists() {
        Some(DiagAssets { mp4, hls_dir })
    } else {
        None
    }
}

/// 诊断页——ES5 严格兼容（WebKit 536）；实验序列仪器化
/// 结果信标：GET /diag/log?m=KEY —— 服务器 stderr+访问日志双通道
pub fn page() -> String {
    r#"<!DOCTYPE html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>diag</title></head>
<body style="margin:0;background:#111;color:#eee;font-size:14px">
<div style="padding:8px">
<b>RetroVid 3DS 诊断 / Diagnostics</b><br>
<span id="st">tap START / 点开始</span>
</div>
<button id="go" style="font-size:20px;padding:12px;margin:8px">START</button>
<video id="v" controls style="width:100%;background:#000;display:none"></video>
<div id="res" style="padding:8px;font-size:12px;color:#8f8"></div>
<script>
(function(){
var n=0,res=[];
// 信标队列化——3DS 的 HTTPC 层并发 XHR 会丢（v0.8.4 实证 preseek 判决字丢失），
// 串行化+完成后再发下一条，牺牲速度换证据完整性
var queue=[],sending=false;
function pump(){
  if(sending||queue.length==0)return;
  sending=true;
  var m=queue.shift();
  try{
    var x=new XMLHttpRequest();
    x.open('GET','/diag/log?n='+(n++)+'&m='+encodeURIComponent(m),true);
    x.onreadystatechange=function(){
      if(x.readyState==4){sending=false;pump();}
    };
    x.send(null);
    // 超时自救——卡死 3s 强制解锁（丢一条好过全灭）
    setTimeout(function(){if(sending){sending=false;pump();}},3000);
  }catch(e){sending=false;}
}
function log(m){
  res.push(m);
  var el=document.getElementById('res');
  el.innerHTML=res.join('<br>');
  queue.push(m);
  pump();
}
function beat(tag){
  queue.push('beat-'+tag+'-'+(n));
  pump();
}
// 基线心跳×3——未播放状态 JS/XHR 活性
beat('base');setTimeout(function(){beat('base');},800);setTimeout(function(){beat('base');},1600);
log('ua:'+navigator.userAgent.substring(0,60));

document.getElementById('go').onclick=function(){
  this.style.display='none';
  var vid=document.getElementById('v');
  vid.style.display='block';
  document.getElementById('st').innerHTML='phase1: mp4 progressive';
  runMp4(vid);
};

function armEvents(vid,tag){
  var evs=['play','playing','seeking','seeked','error','loadedmetadata','timeupdate','stalled','waiting'];
  for(var i=0;i<evs.length;i++){
    (function(ev){
      vid.addEventListener(ev,function(){
        if(ev=='timeupdate')return; // 太吵——只关心离散事件
        log(tag+':'+ev+(ev=='error'?(' code='+(vid.error?vid.error.code:'?')):''));
      });
    })(evs[i]);
  }
}

function runMp4(vid){
  armEvents(vid,'mp4');
  vid.src='/diag/asset.mp4';
  vid.play();
  // 播放中心跳×5——页面 JS 活性判决（系统播放器接管时页面是否冻结）
  var hb=0;
  var iv=setInterval(function(){
    hb++;
    beat('during-mp4');
    if(hb>=5)clearInterval(iv);
  },1000);
  // 2.5s 后 JS seek 测试
  setTimeout(function(){
    log('mp4:preseek ct='+vid.currentTime.toFixed(1)+' dur='+vid.duration);
    var fired=false;
    vid.addEventListener('seeked',function(){fired=true;});
    try{vid.currentTime=6;}catch(e){log('mp4:seek-exc');}
    setTimeout(function(){
      log('mp4:postseek ct='+vid.currentTime.toFixed(1)+' seeked='+fired
        +(Math.abs(vid.currentTime-6)<1.5?' =OK':' =FAIL'));
      runHls(vid);
    },1500);
  },2500);
}

function runHls(vid){
  document.getElementById('st').innerHTML='phase2: hls vod';
  armEvents(vid,'hls');
  vid.src='/diag/hls/index.m3u8';
  vid.play();
  setTimeout(function(){
    log('hls:preseek ct='+vid.currentTime.toFixed(1)+' dur='+vid.duration+' seekable='+(vid.seekable&&vid.seekable.length?vid.seekable.end(0).toFixed(1):'none'));
    var fired=false;
    vid.addEventListener('seeked',function(){fired=true;});
    try{vid.currentTime=6;}catch(e){log('hls:seek-exc');}
    setTimeout(function(){
      log('hls:postseek ct='+vid.currentTime.toFixed(1)+' seeked='+fired
        +(Math.abs(vid.currentTime-6)<1.5?' =OK':' =FAIL'));
      manualPhase(vid);
    },1500);
  },2500);
}

function manualPhase(vid){
  document.getElementById('st').innerHTML='phase3: 请手动拖动进度条 / drag the seek bar manually';
  log('MANUAL:请现在尝试手动拖动进度条');
  var got=false;
  vid.addEventListener('seeking',function(){
    if(!got){got=true;log('manual:seeking-event YES');}
  });
  setTimeout(function(){
    if(!got)log('manual:seeking-event NO(10s)');
    log('DONE-请截图发回 / screenshot this page');
    document.getElementById('st').innerHTML='DONE——截图下屏发回';
  },10000);
}
})();
</script>
</body></html>"#.to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_is_es5_compatible() {
        let html = super::page();
        // 禁 ES6+ 语法——3DS WebKit 536 会整段静默死亡（v0.8.3 升级脚本疑似死因）
        assert!(!html.contains("=>"), "箭头函数禁止");
        assert!(!html.contains("const ") && !html.contains("let "), "const/let 禁止");
        assert!(html.contains("XMLHttpRequest"));
        assert!(html.contains("/diag/log"));
    }
}

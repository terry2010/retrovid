//! 设备索引页/播放页 HTML 生成——纯函数，零框架手写
//!
//! 各设备怪癖规避（docs/LAN_STREAMING.md §4.2）：
//! - Vita：video 标签带 onclick="this.play()" 起播 hack
//! - PSP/Tilefinch：自研布局引擎——禁 flex/grid/复杂 CSS，纯流式
//! - 3DS：大触控目标+直链双保险（直链触发浏览器原生播放）
//! - 全部：文件名 URL 编码 + HTML 转义（XSS/中文名双防）

use super::device::DeviceKind;

/// 列表条目渲染输入——决策（直发/转码）已在 http 层完成
pub struct Row {
    pub id: u64,
    pub name: String,
    /// 播放器页 URL
    pub player_url: String,
    /// 状态徽章文本（"转码" "HD" 等——英文机器稳定词，页面无需三语）
    pub badge: &'static str,
    /// 转换中进度（Some 时显示 % 替代播放链接语义）
    pub converting_pct: Option<u8>,
}

/// jumpbar 等 cross-module 渲染路径共用（esc 一元化——2026-12-16 审计）
pub(crate) fn esc_pub(s: &str) -> String {
    esc(s)
}

/// JS 单引号字符串字面量转义（2026-12-16 审计修复）——`<script>` 是 HTML
/// 原始文本上下文：HTML 实体**不被解码**——esc() 在 JS 字符串里零保护
/// 反而腐蚀 &。正确语义=JS 层转义：反斜杠/引号/换行反斜杠化，
/// `<`/`>` 一律 unicode 转义——`</script>` 序列在 JS 字符串内同样终结
/// script 块（HTML 解析器不识别 JS 字符串边界）——JS-in-HTML 经典突破面
pub(crate) fn esc_js(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '<' => out.push_str("\\x3c"),
            '>' => out.push_str("\\x3e"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// URL 路径段编码——中文文件名刚需（percent-encode 非 ASCII/保留字符）
pub fn urlenc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 索引页——rows 已按库顺序排好
pub fn index(dev: DeviceKind, rows: &[Row], server_url: &str) -> String {
    let head = "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>RetroVid</title></head><body style=\"margin:8px;font-family:sans-serif;background:#111;color:#eee\">";
    let mut body = String::new();
    match dev {
        DeviceKind::Psp => {
            // Tilefinch 自研布局引擎——最朴素的流式 HTML，无 CSS 布局依赖
            body.push_str("<b>RetroVid</b><hr>");
            for r in rows {
                body.push_str(&row_html(r, dev, true));
            }
            if rows.is_empty() {
                body.push_str("<p>No videos yet.</p>");
            }
        }
        _ => {
            body.push_str(&format!(
                "<h3 style=\"margin:4px 0\">RetroVid <small style=\"color:#888\">{}</small></h3>",
                dev.label()
            ));
            for r in rows {
                body.push_str(&row_html(r, dev, false));
            }
            if rows.is_empty() {
                body.push_str("<p style=\"color:#888\">Drag videos into the RetroVid stream window.</p>");
            }
            // 手动设备入口——UA 嗅探失败的逃生门，全部设备路径平铺
            body.push_str("<hr><div style=\"font-size:12px;color:#777\">manual: ");
            for d in [DeviceKind::N3ds, DeviceKind::Vita, DeviceKind::Psp] {
                body.push_str(&format!(
                    "<a style=\"color:#69f\" href=\"{}/{}\">{}</a> ",
                    server_url, d.key(), d.key()
                ));
            }
            body.push_str("</div>");
        }
    }
    // 在线观看区（URL Relay）——站点卡在片库之上：新功能是头条语义
    // （PSP minimal 形态跳过——Tilefinch 布局引擎撑不起卡片，站点页直链可达）
    if !matches!(dev, DeviceKind::Psp) {
        body.push_str(&online_section(dev));
    }
    // 诊断入口——平台实证工具（v0.8.4）；3DS 浏览器问题排查的第一步
    body.push_str("<div style=\"font-size:12px;padding:4px 0\"><a style=\"color:#8a8\" href=\"/diag\">diag</a></div>");
    format!("{head}{body}</body></html>")
}

/// CSS border 三角播放图标——3DS 浏览器（2012 时代 WebKit/NetFront）字体
/// 无 ▶(U+25B6)/⌛/✓ 等符号字形——渲染为豆腐块"口"（用户实证）。
/// border 三角是该年代浏览器就 100% 可靠的技术——零字体依赖。
/// currentColor 继承父级文字色——行链接浅蓝/PLAY 按钮白字通吃
const PLAY_TRI: &str = "<span style=\"display:inline-block;width:0;height:0;border-style:solid;border-width:5px 0 5px 9px;border-color:transparent transparent transparent currentColor;vertical-align:middle;margin-right:3px\"></span>";

fn row_html(r: &Row, _dev: DeviceKind, minimal: bool) -> String {
    let name = esc(&r.name);
    let url = esc(&r.player_url);
    // 边转边播语义（v0.8.5 修复）：live 转码 pct 是附加状态不是禁播标记——
    // 行必须保持可点（转码中恰恰是可播的），pct 作徽标后缀
    let badge = match (r.badge, r.converting_pct) {
        ("live", Some(pct)) => format!("live {pct}%"),
        ("ready", _) => "ready+seek".to_string(),
        (b, _) => b.to_string(),
    };
    // 队列转换中（未曾转码会话的原始语义）保留禁播分支：badge 空+pct=纯转换占位
    if r.badge.is_empty()
        && let Some(pct) = r.converting_pct {
            return if minimal {
                format!("<div>{name} ({pct}%)</div>")
            } else {
                format!("<div style=\"padding:10px;margin:6px 0;background:#222;border-radius:8px;color:#777\">{name} — {pct}%</div>")
            };
        }
    // format! 内联捕获已完整替换——历史上尾随的 .replace("{name}") 是
    // 双替换腐蚀面（文件名含字面 {name} 时输出翻倍畸形），2026-12-16 审计摘除
    if minimal {
        format!("<div><a href=\"{url}\">{PLAY_TRI} {name}</a> <small>{badge}</small></div>")
    } else {
        // 大触控目标——3DS 下屏 320px 宽/ Vita 触屏
        format!(
            "<a href=\"{url}\" style=\"display:block;padding:14px;margin:8px 0;background:#234;color:#9cf;\
             border-radius:8px;text-decoration:none;font-size:18px\">{PLAY_TRI} {name}\
             <small style=\"color:#688;margin-left:8px\">{badge}</small></a>"
        )
    }
}

/// 播放器页——video 标签+直链双保险
/// src_is_hls: Vita/3DS 浏览器对 m3u8 的处理依赖 video 标签 src 直给
/// live→vod 升级参数——初始 HLS 播放时注入轮询脚本所需
pub struct PlayerUpgrade {
    /// 转码生产进度微端点——扩窗轮询数据源（v0.9.6）
    pub livestat_url: String,
    /// jump 排动态刷新端点——转码推进时链接范围自动生长（v0.9.5）
    pub jumpbar_url: String,
    /// 无参数基础 playlist URL——扩窗 reload 的地址（cache-bust 参数运行时拼）
    pub playlist_url: String,
}

/// 字幕 track 渲染参数——url+显示名+语言码（v0.9.11 标签真实化）
pub struct SubTrack {
    pub url: String,
    pub label: String,
    pub srclang: String,
}

#[allow(clippy::too_many_arguments)]
pub fn player(name: &str, src_url: &str, dev: DeviceKind, subtitle_track: Option<SubTrack>, upgrade: Option<&PlayerUpgrade>, stereo: bool, jumps: &[(String, u32)], tail_html: &str) -> String {
    let name_e = esc(name);
    let src = esc(src_url);
    // beacon 日志的 src 走 JS 字符串上下文——esc() 的 HTML 实体在 <script>
    // 原始文本不解码=零保护（PL/ST/jumpbar 同款类别，2026-12-17 审计补漏）
    let src_js = esc_js(src_url);
    // Vita 起播怪癖实证规避：onclick this.play()
    let onclick = if dev == DeviceKind::Vita { " onclick=\"this.play()\"" } else { "" };
    // 字幕 track——3DS 官方规格含 "Video Subtitle"，浏览器原生开关控制（v0.8.2）。
    // label/srclang 真实化（v0.9.11）——写死的 "Subtitles" 让多语片无从分辨
    let track = subtitle_track
        .map(|t| format!("<track kind=\"subtitles\" src=\"{}\" srclang=\"{}\" label=\"{}\" default>", esc(&t.url), esc(&t.srclang), esc(&t.label)))
        .unwrap_or_default();
    // 字幕守望（v0.9.17 播放中后挂场景）——track 是页面加载时静态注入的，
    // 播放中拖到 Mac 上的字幕无法进入已加载页面：动态注入字幕轨在 3DS 冻结
    // 内核无解（addTextTrack API 2012-01 才进 WebKit 晚于内核冻结；原生字幕
    // 菜单不动态刷新——平台限制实证链见 AGENTS.md）。能做的最好体验：
    // 无 track 页面每 8s 轮询挂载状态——字幕出现即顶部弹出可点提示，
    // 用户点击手动重载——重载页静态 track 生效，字幕菜单即可选
    let subwatch = if track.is_empty() {
        "<script>(function(){        var pid=location.pathname.split('/').pop();        setInterval(function(){try{        var x=new XMLHttpRequest();        x.open('GET','/substatus/'+pid,true);        x.onreadystatechange=function(){        if(x.readyState==4&&x.responseText.charAt(0)=='1'){        if(document.getElementById('subhint'))return;        var a=document.createElement('a');        a.id='subhint';        a.href='#';        a.style.cssText='display:block;padding:10px;margin:6px 0;background:#532;color:#fd8;font-size:14px;text-align:center;text-decoration:none';        a.innerHTML='Subtitle added - tap here to enable';        a.onclick=function(){location.reload();return false;};        document.body.insertBefore(a,document.body.firstChild);        }};        x.send(null);}catch(e){}},8000);        })();</script>"
    } else {
        ""
    };
    // 3DS 浏览器视口实测 320×240 CSS px（viddim 信标实证），且**浏览器在
    // 320px 视口宽处硬裁切**——800px 宽溢出方案实证失败（cw=800 但 bsw=800
    // 横向溢出布局崩、PLAY 按钮消失、只见左眼局部）。水平溢出是死路：
    // SBS 帧无法在元素盒内撑满屏高。暂回退 width:100% 保可用性，立体正确
    // 呈现路径待研究（3DS 原生 3D 视频嵌入语义）。
    let vstyle = "width:100%;background:#000";
    let btnstyle = "font-size:22px;padding:14px 28px;width:100%";
    // 播放错误信标——MediaError.code 回传服务器（2=network 3=decode 4=src_not_supported），
    // 一比特信息区分解码失败/拉流失败/格式拒绝（032-2902 类谜案的判决性证据）。
    // 3DS 播放器接管后 JS 存活已实证（diag 心跳）——信标通道可靠
    let video = format!(
        "{subwatch}<video id=\"v\" controls autoplay{onclick} style=\"{vstyle}\" src=\"{src}\">{track}</video>\
         <div style=\"padding:8px\"><button style=\"{btnstyle}\"\
         onclick=\"var v=document.getElementById('v');v.play();this.style.display='none'\">{PLAY_TRI} PLAY</button></div>\
         <script>(function(){{var v=document.getElementById('v');if(!v)return;\
         function beacon(m){{try{{var x=new XMLHttpRequest();x.open('GET','/diag/log?m='+encodeURIComponent(m),true);x.send(null);}}catch(e){{}}}}\
         v.addEventListener('error',function(){{var c=v.error?(v.error.code||0):-1;\
         beacon('player-error code='+c+' src={src_js}');\
         var d=document.createElement('div');\
         d.style.cssText='padding:8px;background:#522;color:#faa;font-size:13px';\
         d.innerHTML='playback error code='+c+' — エラー発生 / error';\
         document.body.insertBefore(d,v.parentNode.nextSibling);\
         }},true);\
         v.addEventListener('stalled',function(){{beacon('player-stalled src={src_js}');}},true);\
         v.addEventListener('loadedmetadata',function(){{\
         var r=v.getBoundingClientRect?v.getBoundingClientRect():{{left:0,top:0,width:0,height:0}};\
         beacon('viddim vw='+v.videoWidth+'x'+v.videoHeight\
         +' cw='+v.clientWidth+'x'+v.clientHeight\
         +' r='+Math.round(r.width)+'x'+Math.round(r.height)\
         +'@'+Math.round(r.left)+','+Math.round(r.top)\
         +' iw='+(window.innerWidth||0)+'x'+(window.innerHeight||0)\
         +' sw='+(screen.width||0)+'x'+(screen.height||0)\
         +' bsw='+(document.body?document.body.scrollWidth:0)+'x'+(document.body?document.body.scrollHeight:0)\
         +' dpr='+(window.devicePixelRatio||1)+' src={src_js}');\
         }},true);\
         }})();</script>"
    );

    // 3D 操作提示——MP4 容器无法携带 stereo 元数据（v0.7.1 实证），
    // frame-packing SEI 已注入但浏览器是否识别未经真机证实——提示是保底 UX。
    // 双语并排：LAN 页面无 i18n 框架，3DS 用户群中日英混杂（三语纪律的务实落地）
    let hint3d = if stereo {
        "<div style=\"padding:6px 8px;background:#223;color:#adf;font-size:12px\">         3D video: if not auto-detected, tap 3D Display (bottom-right) &rarr; Side by Side<br>         3D映像：自動検出されない場合は右下の 3D Display &rarr; Side by Side         </div>"
    } else {
        ""
    };

    // VOD 窗扩窗引擎（v0.9.6 核心交互）——"边转边看且可拖"的最终形态：
    // 服务端把 event 播放列表伪装成完整 VOD（只含已产分片+ENDLIST 谎言），
    // 播放器以为是短片=原生条全程可拖（diag 实证能力）；本脚本每 5s 轮询
    // 生产进度，窗边距≥45s 且距上次扩窗≥45s 时 reload 扩窗（w 参数 cache-bust
    // 防浏览器缓存死 playlist），落点位置经 loadedmetadata 后 currentTime 恢复
    // （diag 双重实证：HLS VOD 程序化 seek=OK、首次用户手势后 play() 可行）。
    // v0.9.8 全长预写架构：播放清单出生即全片时长（未产分片预写+挂起服务
    // 兜底），扩窗引擎退役——追到生产前沿表现为自动缓冲而非 ended，转码
    // 推进后自然续播。JS 只剩三职：黄条实况、done 一次性精化 reload、jumpTo。
    // 用户拖动后 8s 内不打扰（done-reload 防抖）。
    let upgrade_js = upgrade
        .map(|u| format!(
            "<div id=\"tcbar\" style=\"padding:6px 8px;background:#332;color:#fd8;font-size:12px\">\
             transcoding — full timeline; seeking ahead buffers until ready<br>\
             変換中——全長シーク可、未変換部は追いつくまでバッファ</div>\
             <script>(function(){{\
             var v=document.getElementById('v');if(!v)return;\
             var PL='{pl}';var ST='{st}';\
             function fmtT(s){{s=Math.floor(s);var h=Math.floor(s/3600),m=Math.floor((s%3600)/60),x=s%60;var mm=(x<10?'0':'')+x;if(h>0)return h+':'+(m<10?'0':'')+m+':'+mm;return m+':'+mm;}}\
             var loadedEnd=0,lastReload=0,doneSeen=false,lastUserSeek=0;\
             v.addEventListener('loadedmetadata',function(){{if(v.duration>0)loadedEnd=v.duration;}},true);\
             v.addEventListener('seeking',function(){{lastUserSeek=Date.now();}},true);\
             function reloadAt(t){{\
             var now=Date.now();lastReload=now;\
             var paused=v.paused;\
             var once=false;\
             var h=function(){{\
             if(once)return;once=true;\
             v.removeEventListener('loadedmetadata',h,true);\
             try{{v.currentTime=Math.max(0,t);}}catch(e){{}}\
             if(!paused){{try{{v.play();}}catch(e2){{}}}}\
             }};\
             v.addEventListener('loadedmetadata',h,true);\
             var sep=PL.indexOf('?')>=0?'&':'?';\
             v.src=PL+sep+'w='+Math.floor(now/1000);\
             try{{if(v.load)v.load();}}catch(e3){{}}\
             }}\
             window.jumpTo=function(t){{\
             if(v.duration&&t<v.duration-1){{try{{v.currentTime=t;}}catch(e){{}}}}\
             else{{reloadAt(t);}}\
             }};\
             function poll(){{\
             var x=new XMLHttpRequest();\
             x.open('GET',ST,true);\
             x.onreadystatechange=function(){{\
             if(x.readyState==4){{\
             if(x.status==200){{\
             var p=x.responseText.split('|');\
             var prod=parseInt(p[0],10)||0;\
             var dn=(p[1]=='1');\
             var now=Date.now();\
             var busy=(now-lastUserSeek)<8000;\
             var bar=document.getElementById('tcbar');\
             if(bar&&p.length>3){{\
             var tot=parseInt(p[3],10)||0;\
             if(dn){{bar.style.display='none';}}\
             else if(tot>0){{bar.innerHTML='transcoding '+fmtT(prod)+' / '+fmtT(tot)+' — full timeline, seek freely<br>変換中 '+fmtT(prod)+' / '+fmtT(tot)+'——全長シーク可';}}\
             }}\
             if(dn&&!doneSeen&&!busy){{\
             doneSeen=true;reloadAt(v.currentTime||0);\
             }}\
             }}\
             if(!doneSeen)setTimeout(poll,5000);\
             }}\
             }};\
             x.send(null);}}\
             setTimeout(poll,5000);\
             }})();</script>",
            pl = esc_js(&u.playlist_url),
            st = esc_js(&u.livestat_url)
        ))
        .unwrap_or_default();

    // jump 排生长轮询——独立于扩窗引擎（jumpTo 定义之后才会触发，5s 延迟保底）
    let jumpbar_js = upgrade
        .map(|u| format!(
            "<script>(function(){{\
             function refresh(){{\
             var x=new XMLHttpRequest();\
             x.open('GET','{}',true);\
             x.onreadystatechange=function(){{\
             if(x.readyState==4&&x.status==200){{\
             var jb=document.getElementById('jumpbar');\
             if(jb&&x.responseText.length>0)jb.innerHTML=x.responseText;\
             }}}};\
             x.send(null);\
             setTimeout(refresh,5000);}}\
             setTimeout(refresh,5000);\
             }})();</script>",
            // esc_js 非 esc（2026-12-16 九轮审计补漏）——JS 单引号字符串上下文
            // 与 PL/ST 同类别：HTML 实体在 script 原始文本不解码=零保护+腐蚀。
            // 现行 URL 纯数字不可利用，但类别错误必须在册为零
            esc_js(&u.jumpbar_url)
        ))
        .unwrap_or_default();

    // 跳转刻度排——pseudo-streaming 伪拖动的 UI 面：
    // 每个链接=带 seg 参数的重载，服务器 playlist 手术从该分片起播。
    // 无 seek 能力的客户端上唯一可行的"进度条"（v0.9.1 核心交互）
    // jump 排容器——初始静态渲染（快照），JS 轮询 /jumpbar 动态生长。
    // 容器始终存在（哪怕空）——否则轮询无处挂载
    let jump_inner = if jumps.len() > 1 {
        let mut inner = String::from("jump: ");
        for (label, secs) in jumps {
            inner.push_str(&format!(
                "<a style=\"color:#8cf;text-decoration:none;padding:4px 6px\" href=\"#\" onclick=\"jumpTo({secs});return false\">{}</a> ",
                esc(label)
            ));
        }
        inner
    } else {
        String::new()
    };
    let jump_bar = format!(
        "<div id=\"jumpbar\" style=\"padding:6px 8px;font-size:13px\">{jump_inner}</div>"
    );
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{name_e}</title></head>\
         <body style=\"margin:0;background:#000\">{video}{hint3d}{upgrade_js}{jumpbar_js}{jump_bar}\
         <div style=\"padding:8px\"><a style=\"color:#69f\" href=\"{src}\">{name_e}</a></div>{tail_html}\
         </body></html>"
    )
}

// ———— 在线观看（URL Relay）页面群————
// ASCII/英文文案纪律：3DS NetFront 字体无中文/日文宽字形保障（既有一致纪律）

use super::remote::Site;

/// 首页在线区——站点字符牌卡（商标纪律：自制字符徽标不用官方 logo）
fn online_section(_dev: DeviceKind) -> String {
    let mut out = String::from("<hr><div style=\"padding:6px 0\"><b>Online</b> ");
    for (site, label) in [(Site::YouTube, "YouTube"), (Site::Bilibili, "bilibili")] {
        out.push_str(&format!(
            "<a href=\"/online/{}\" style=\"text-decoration:none\">\
             <span style=\"display:inline-block;background:{};color:#fff;font-weight:bold;\
             width:22px;height:22px;line-height:22px;text-align:center;border-radius:4px;margin:0 2px\">{}</span>\
             <span style=\"color:#69f;font-size:13px\">{}</span></a> ",
            site.key(), site.badge_color(), site.badge(), label
        ));
    }
    out.push_str("</div>");
    out
}

/// 在线列表行——搜索/相关/推送三处共用形态
pub struct OnlineRow {
    pub id: u64,
    pub title: String,
    pub duration: String,
    pub uploader: String,
}

/// 行渲染——link 模板按区分裂开：
/// 推送区=队列一等条目直链 /player/（参数已随队列持久）；
/// 搜索/相关结果=注册表瞬态条目走 /online/enqueue/（点击即入队转正）
fn online_rows_html(rows: &[OnlineRow], link_tpl: &str) -> String {
    let mut out = String::new();
    for r in rows {
        let up = if r.uploader.is_empty() { String::new() } else { format!(" — {}", esc(&r.uploader)) };
        out.push_str(&format!(
            "<div style=\"padding:8px 4px;border-bottom:1px solid #333\">\
             <a style=\"color:#8cf;text-decoration:none;font-size:15px\" href=\"{}\">{} {}</a>\
             <span style=\"color:#888;font-size:12px\"> {}{}</span></div>",
            link_tpl.replace("{}", &r.id.to_string()), PLAY_TRI, esc(&r.title), esc(&r.duration), up
        ));
    }
    out
}

fn online_head(title: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title></head><body style=\"margin:8px;font-family:sans-serif;background:#111;color:#eee\">",
        esc(title)
    )
}

/// 站内页——搜索框（纯 form GET 无 JS 依赖）+快捷词链+推送列表
pub fn online_site(site: Site, _dev: DeviceKind, has_ytdlp: bool, terms: &[String], pinned: &[OnlineRow]) -> String {
    let label = match site {
        Site::YouTube => "YouTube",
        Site::Bilibili => "bilibili",
    };
    let mut body = online_head(label);
    body.push_str(&format!(
        "<div style=\"padding:4px 0\"><a style=\"color:#69f;font-size:12px\" href=\"/\">&lt;&lt; library</a></div>\
         <h4 style=\"margin:6px 0\"><span style=\"display:inline-block;background:{};color:#fff;font-weight:bold;\
         width:20px;height:20px;line-height:20px;text-align:center;border-radius:4px\">{}</span> {}</h4>",
        site.badge_color(), site.badge(), label
    ));
    if !has_ytdlp {
        body.push_str("<div style=\"background:#422;color:#faa;padding:8px;font-size:13px\">yt-dlp missing — online playback unavailable</div>");
    }
    // 搜索框——input size 小（3DS 屏宽 320/400px 物理）
    body.push_str(&format!(
        "<form action=\"/online/{}/search\" method=\"get\" style=\"margin:8px 0\">\
         <input type=\"text\" name=\"q\" size=\"18\" style=\"font-size:16px;padding:4px\">\
         <input type=\"submit\" value=\"Go\" style=\"font-size:16px;padding:4px 10px\"></form>",
        site.key()
    ));
    // 快捷词——桌面预配，点即搜（3DS 键盘输入痛点的主缓解）
    if !terms.is_empty() {
        body.push_str("<div style=\"padding:4px 0;font-size:13px;color:#888\">quick: ");
        for t in terms {
            body.push_str(&format!(
                "<a style=\"color:#8cf;text-decoration:none;padding:3px 6px\" href=\"/online/{}/search?q={}\">{}</a> ",
                site.key(), urlenc(t), esc(t)
            ));
        }
        body.push_str("</div>");
    }
    if !pinned.is_empty() {
        body.push_str("<div style=\"padding:6px 0;color:#888;font-size:13px\">— pushed —</div>");
        body.push_str(&online_rows_html(pinned, "/player/{}"));
    } else {
        body.push_str("<div style=\"padding:8px 0;color:#666;font-size:13px\">push videos from the RetroVid stream panel</div>");
    }
    body.push_str("</body></html>");
    body
}

/// 搜索/相关结果页——同构渲染（query 展示含 HTML 转义）
pub fn online_results(site: Site, _dev: DeviceKind, query: &str, rows: &[OnlineRow], error: Option<String>) -> String {
    let mut body = online_head("results");
    body.push_str(&format!(
        "<div style=\"padding:4px 0\"><a style=\"color:#69f;font-size:12px\" href=\"/online/{}\">&lt;&lt; {}</a></div>",
        site.key(), site.key()
    ));
    if query != "related" {
        // 搜索词回显在输入框——换词只需编辑（3DS 键盘痛点缓解）
        body.push_str(&format!(
            "<form action=\"/online/{}/search\" method=\"get\" style=\"margin:6px 0\">\
             <input type=\"text\" name=\"q\" size=\"18\" value=\"{}\" style=\"font-size:16px;padding:4px\">\
             <input type=\"submit\" value=\"Go\" style=\"font-size:16px;padding:4px 10px\"></form>",
            site.key(), esc(query)
        ));
    } else {
        body.push_str("<div style=\"color:#888;font-size:13px;padding:4px 0\">related videos</div>");
    }
    if let Some(e) = &error {
        body.push_str(&format!("<div style=\"background:#422;color:#faa;padding:8px;font-size:13px\">{}</div>", esc(e)));
    }
    if rows.is_empty() && error.is_none() {
        body.push_str("<div style=\"color:#666;padding:8px 0\">no results</div>");
    }
    body.push_str(&online_rows_html(rows, "/online/enqueue/{}"));
    body.push_str("</body></html>");
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, name: &str) -> Row {
        Row { id, name: name.into(), player_url: format!("/player/{id}"), badge: "HD", converting_pct: None }
    }

    /// {name} 畸形文件名防腐回归锁（2026-12-16 审计实证）——
    /// format! 内联捕获已替换 {name}，尾随 .replace 是双替换腐蚀面：
    /// 文件名含字面 {name} 时输出 xx{name}yy 畸形（死代码非死害）
    /// esc_js 类别正确性回归锁（2026-12-16 审计修复）——script 原始文本
    /// 上下文里 HTML 实体零保护，JS 层转义才是正解
    #[test]
    fn esc_js_breakout_resistant() {
        // 引号突破——' 必须反斜杠化
        assert_eq!(super::esc_js("x'y"), "x\\'y");
        // </script> 终结突破——< 必须 unicode 转义（HTML 解析器无视 JS 字符串边界）
        assert!(!super::esc_js("</script>").contains("</"), "script 终结序列不得存活");
        assert_eq!(super::esc_js("</script>"), "\\x3c/script\\x3e");
        // 反斜杠自身——先转义
        assert_eq!(super::esc_js("a\\b"), "a\\\\b");
        // 换行——JS 单引号串禁字面换行
        assert_eq!(super::esc_js("l1\nl2"), "l1\\nl2");
        // 正常 URL 原文无损（数字+斜杠+问号等号全不在转义集）
        assert_eq!(super::esc_js("/live/3/3ds/index.m3u8"), "/live/3/3ds/index.m3u8");
    }

    #[test]
    fn row_html_literal_brace_name_not_doubled() {
        let html = row_html(&row(1, "x{name}y"), DeviceKind::N3ds, false);
        assert!(html.contains("x{name}y"), "文件名必须原样呈现: {html}");
        assert!(!html.contains("xx{name}yy"), "双替换腐蚀: {html}");
        // 正常名阴性对照——普通文件名不受影响
        let ok = row_html(&row(2, "normal movie"), DeviceKind::N3ds, false);
        assert!(ok.contains("normal movie"));
    }

    /// beacon src 的 JS 上下文类别锁（2026-12-17 审计补漏）——src 同时进
    /// HTML 属性（src="/href=" 用 esc）与 <script> JS 串（beacon 用 esc_js）。
    /// 引号/尖括号入 src_url 时 JS 侧必须反斜杠化/unicode 转义，HTML 侧实体编码
    #[test]
    fn player_beacon_src_js_escaped() {
        let html = player("x", "/f/1'?q='</script>", DeviceKind::N3ds, None, None, false, &[], "");
        // JS 上下文：' 必须 \'、< 必须 \x3c——裸 ' 即串突破、裸 <script> 终结序列
        assert!(html.contains("src=/f/1\\'?q=\\'\\x3c/script\\x3e"), "beacon src 必须 JS 转义: {html}");
        assert!(!html.contains("src=/f/1'?q='</script>"), "JS 串内不得存活裸引号/尖括号");
        // HTML 属性上下文不受影响——esc 实体编码仍在
        assert!(html.contains("src=\"/f/1'?q='&lt;/script&gt;\""), "video src 属性仍走 esc: {html}");
    }

    /// online 页面族覆盖（v1.2.2 战役）——纯字符串生成器全参数形态扫荡
    #[test]
    fn online_pages_all_shapes() {
        fn row() -> OnlineRow {
            OnlineRow {
                id: 7,
                title: "标题<x>".into(),
                duration: "10:00".into(),
                uploader: "up主".into(),
            }
        }
        // site 页四态: terms/pinned 有无组合
        for (terms, pinned) in [
            (vec!["喵喵".to_string()], vec![row()]),
            (vec![], vec![]),
            (vec!["a".to_string()], vec![]),
            (vec![], vec![row()]),
        ] {
            let h = online_site(Site::Bilibili, DeviceKind::N3ds, true, &terms, &pinned);
            assert!(h.contains("</html>"), "完整 html: terms={} pinned={}", terms.len(), pinned.len());
        }
        let h = online_site(Site::YouTube, DeviceKind::N3ds, true, &["q".to_string()], &[row()]);
        assert!(h.contains("/online/youtube/search"), "站点 key 入链");
        assert!(h.contains("quick:"), "快捷词区呈现");
        // results 页三态: 普通搜索/related/错误
        let r1 = online_results(Site::Bilibili, DeviceKind::N3ds, "query<x>", &[row()], None);
        assert!(r1.contains("query&lt;x&gt;"), "搜索词转义回显");
        let r2 = online_results(Site::Bilibili, DeviceKind::N3ds, "related", &[], None);
        assert!(r2.contains("related videos"));
        assert!(r2.contains("no results"));
        let r3 = online_results(Site::YouTube, DeviceKind::N3ds, "q", &[], Some("boom<x>".into()));
        assert!(r3.contains("boom&lt;x&gt;"), "错误转义呈现");
        assert!(!r3.contains("no results"), "有错误不显示空态");
        // rows_html 链接模板——enqueue 形态
        assert!(r1.contains("/online/enqueue/"), "结果页入队链");
        // esc 防腐——row 标题进 html 必须实体化
        assert!(r1.contains("标题&lt;x&gt;"), "标题转义: {r1}");
    }

    #[test]
    fn urlenc_chinese() {
        assert_eq!(urlenc("abc-def_1.2~x"), "abc-def_1.2~x");
        let enc = urlenc("我的电影.mp4");
        assert!(enc.starts_with("%E6%88%91"), "中文必须编码: {enc}");
        assert!(enc.ends_with(".mp4"));
    }

    #[test]
    fn vita_player_has_onclick_hack() {
        let html = player("x", "/f/1", DeviceKind::Vita, None, None, false, &[], "");
        assert!(html.contains("onclick=\"this.play()\""), "Vita 起播 hack 必须在");
        let html2 = player("x", "/f/1", DeviceKind::Psp, None, None, false, &[], "");
        // 精确化（v0.9.0）：大 PLAY 按钮也有 onclick（全设备统一手势），
        // Vita hack 的语义边界是 video 标签上的 this.play()——断言目标必须锚定它
        assert!(!html2.contains("<video id=\"v\" controls autoplay onclick"), "其他设备 video 标签不画蛇添足");
    }

    #[test]
    fn psp_index_is_minimal() {
        let html = index(DeviceKind::Psp, &[row(1, "a<b>\"’")], "http://x");
        assert!(!html.contains("flex") && !html.contains("grid"), "PSP 页禁现代布局");
        assert!(html.contains("a&lt;b&gt;"), "HTML 转义必须生效");
    }

    /// 完成重载延期语义结构锁（2026-12-16 九轮审计修复）——doneSeen 曾
    /// 在 busy 判定**之前**无条件落锁：转码完成瞬间用户在拖动=一次性
    /// reload 被吞，终版完整播放列表（ENDLIST/全片尾段）永不加载=尾部
    /// 播放残缺。正确语义：doneSeen 只在真执行 reload 时落锁——busy 期
    /// 延期而非吞没。结构断言锁定修正后的守卫形状
    #[test]
    fn player_done_reload_deferred_not_swallowed() {
        let u = PlayerUpgrade {
            playlist_url: "/pl/1".into(),
            livestat_url: "/st/1".into(),
            jumpbar_url: "/jb/1".into(),
        };
        let html = player("film", "/x.m3u8", DeviceKind::N3ds, None, Some(&u), false, &[], "");
        assert!(
            html.contains("if(dn&&!doneSeen&&!busy)"),
            "doneSeen 必须与 !busy 合取同判——吞没型分离判定是回归"
        );
        assert!(
            !html.contains("doneSeen=true;if(!busy)"),
            "旧吞没语形不得复活"
        );
    }

    /// 字幕守望哨兵（v0.9.17）——无字幕页必须注入轮询 JS（播放中后挂的
    /// 唯一可用路径），有字幕页不得赘载
    #[test]
    fn player_subwatch_injected_only_without_track() {
        let html_no_sub = player("film", "/x.m3u8", DeviceKind::N3ds, None, None, false, &[], "");
        assert!(html_no_sub.contains("/substatus/"), "无字幕页必须有守望轮询");
        assert!(html_no_sub.contains("Subtitle added"), "提示文案必须在页");
        let html_with_sub = player(
            "film", "/x.m3u8", DeviceKind::N3ds,
            Some(SubTrack { url: "/sub/1".into(), label: "English".into(), srclang: "en".into() }),
            None, false, &[], "",
        );
        assert!(!html_with_sub.contains("/substatus/"), "已有字幕轨的页不需要守望");
        assert!(html_with_sub.contains("<track"), "track 元素必须在");
    }

    #[test]
    fn converting_row_shows_progress() {
        // 新语义（v0.8.5）：badge 空+pct=队列转换占位——禁播无播放按钮
        let mut r = row(1, "film");
        r.badge = "";
        r.converting_pct = Some(42);
        let html = index(DeviceKind::N3ds, &[r], "http://x");
        assert!(html.contains("42%"), "转换中进度应显示");
        assert!(!html.contains(PLAY_TRI), "转换中不显示播放按钮");
    }

    #[test]
    fn live_row_stays_tappable_with_pct() {
        // 边转边播语义：live+pct 行必须可点（转码中恰恰是可播的），pct 作徽标后缀
        let mut r = row(1, "film");
        r.badge = "live";
        r.converting_pct = Some(42);
        let html = index(DeviceKind::N3ds, &[r], "http://x");
        assert!(html.contains("live 42%"), "live pct 徽标: {html}");
        assert!(html.contains(PLAY_TRI), "live 行必须可播——禁播放按钮=边转边播死亡");
        // ready 终态——seek 承诺一眼可见
        let mut r2 = row(2, "film");
        r2.badge = "ready";
        r2.converting_pct = Some(100);
        let html2 = index(DeviceKind::N3ds, &[r2], "http://x");
        assert!(html2.contains("ready+seek"), "ready 徽标: {html2}");
    }
}

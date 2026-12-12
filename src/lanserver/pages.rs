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
    // 诊断入口——平台实证工具（v0.8.4）；3DS 浏览器问题排查的第一步
    body.push_str("<div style=\"font-size:12px;padding:4px 0\"><a style=\"color:#8a8\" href=\"/diag\">diag 诊断</a></div>");
    format!("{head}{body}</body></html>")
}

fn row_html(r: &Row, _dev: DeviceKind, minimal: bool) -> String {
    let name = esc(&r.name);
    let url = esc(&r.player_url);
    // 边转边播语义（v0.8.5 修复）：live 转码 pct 是附加状态不是禁播标记——
    // 行必须保持可点（转码中恰恰是可播的），pct 作徽标后缀
    let badge = match (r.badge, r.converting_pct) {
        ("live", Some(pct)) => format!("live {pct}%"),
        ("ready", _) => "ready✓seek".to_string(),
        (b, _) => b.to_string(),
    };
    // 队列转换中（未曾转码会话的原始语义）保留禁播分支：badge 空+pct=纯转换占位
    if r.badge.is_empty()
        && let Some(pct) = r.converting_pct {
            return if minimal {
                format!("<div>&#8987; {name} ({pct}%)</div>")
            } else {
                format!("<div style=\"padding:10px;margin:6px 0;background:#222;border-radius:8px;color:#777\">&#8987; {name} — {pct}%</div>")
            };
        }
    if minimal {
        format!("<div><a href=\"{url}\">&#9654; {name}</a> <small>{badge}</small></div>")
    } else {
        // 大触控目标——3DS 下屏 320px 宽/ Vita 触屏
        format!(
            "<a href=\"{url}\" style=\"display:block;padding:14px;margin:8px 0;background:#234;color:#9cf;\
             border-radius:8px;text-decoration:none;font-size:18px\">&#9654; {name}\
             <small style=\"color:#688;margin-left:8px\">{badge}</small></a>"
        )
    }
    .replace("{name}", &name)
}

/// 播放器页——video 标签+直链双保险
/// src_is_hls: Vita/3DS 浏览器对 m3u8 的处理依赖 video 标签 src 直给
/// live→vod 升级参数——初始 HLS 播放时注入轮询脚本所需
pub struct PlayerUpgrade {
    pub status_url: String,
    /// 升级按钮的跳转前缀——`/player/{id}?seg=`，点击时拼当前分片号
    pub seek_url_prefix: String,
    /// jump 排动态刷新端点——转码推进时链接范围自动生长（v0.9.5）
    pub jumpbar_url: String,
}

pub fn player(name: &str, src_url: &str, dev: DeviceKind, subtitle_track: Option<&str>, upgrade: Option<&PlayerUpgrade>, stereo: bool, jumps: &[(String, String)]) -> String {
    let name_e = esc(name);
    let src = esc(src_url);
    // Vita 起播怪癖实证规避：onclick this.play()
    let onclick = if dev == DeviceKind::Vita { " onclick=\"this.play()\"" } else { "" };
    // 字幕 track——3DS 官方规格含 "Video Subtitle"，浏览器原生开关控制（v0.8.2）
    let track = subtitle_track
        .map(|u| format!("<track kind=\"subtitles\" src=\"{}\" srclang=\"und\" label=\"Subtitles\" default>", esc(u)))
        .unwrap_or_default();
    // 播放错误信标——MediaError.code 回传服务器（2=network 3=decode 4=src_not_supported），
    // 一比特信息区分解码失败/拉流失败/格式拒绝（032-2902 类谜案的判决性证据）。
    // 3DS 播放器接管后 JS 存活已实证（diag 心跳）——信标通道可靠
    let video = format!(
        "<video id=\"v\" controls autoplay{onclick} style=\"width:100%;background:#000\" src=\"{src}\">{track}</video>\
         <div style=\"padding:8px\"><button style=\"font-size:22px;padding:14px 28px;width:100%\"\
         onclick=\"var v=document.getElementById('v');v.play();this.style.display='none'\">&#9654; PLAY</button></div>\
         <script>(function(){{var v=document.getElementById('v');if(!v)return;\
         function beacon(m){{try{{var x=new XMLHttpRequest();x.open('GET','/diaglog?m='+encodeURIComponent(m),true);x.send(null);}}catch(e){{}}}}\
         v.addEventListener('error',function(){{var c=v.error?(v.error.code||0):-1;\
         beacon('player-error code='+c+' src={src}');\
         var d=document.createElement('div');\
         d.style.cssText='padding:8px;background:#522;color:#faa;font-size:13px';\
         d.innerHTML='playback error code='+c+' — エラー発生 / error';\
         document.body.insertBefore(d,v.parentNode.nextSibling);\
         }},true);\
         v.addEventListener('stalled',function(){{beacon('player-stalled src={src}');}},true);\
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

    // live→vod 动态升级——v0.9.1 交互定稿：
    // 轮询就绪后显示绿按钮（不自动打断播放——转码完成时用户可能正看到关键处），
    // 点击=跳 /player/{id}?seg=当前分片——playlist 手术从该点起播且已 VOD 化。
    // 位置保持不靠 JS seek（能力未证），靠服务器端手术（能力已证）——全链路实证
    let upgrade_js = upgrade
        .map(|u| format!(
            "<div style=\"padding:6px 8px;background:#332;color:#fd8;font-size:12px\">\
             transcoding — use <b>jump</b> links below to skip ahead; full seek unlocks when ready<br>\
             変換中——下の jump リンクで先へ飛べます。完了後シーク全面解除</div>\
            <div id=\"upg\" style=\"display:none;padding:8px\">\
             <button style=\"font-size:18px;padding:12px;width:100%;background:#263;color:#afa;border:none\"\
             onclick=\"var v=document.getElementById('v');var t=0;try{{t=v.currentTime||0;}}catch(e){{}};\
             window.location='{}'+Math.floor(t/4)\">\
             &#9989; seek ready — tap to unlock / シーク解除</button></div>\
             <script>(function(){{\
             var done=false;\
             function poll(){{if(done)return;\
             var x=new XMLHttpRequest();\
             x.open('GET','{}',true);\
             x.onreadystatechange=function(){{\
             if(x.readyState==4){{\
             if(x.status==200&&x.responseText.charAt(0)=='1'){{\
             done=true;\
             var b=document.getElementById('upg');\
             if(b)b.style.display='block';\
             }}else{{setTimeout(poll,3000);}}\
             }}}};\
             x.send(null);}}\
             setTimeout(poll,3000);}})();\
             (function(){{\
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
            esc(&u.status_url),
            esc(&u.seek_url_prefix),
            esc(&u.jumpbar_url)
        ))
        .unwrap_or_default();

    // 跳转刻度排——pseudo-streaming 伪拖动的 UI 面：
    // 每个链接=带 seg 参数的重载，服务器 playlist 手术从该分片起播。
    // 无 seek 能力的客户端上唯一可行的"进度条"（v0.9.1 核心交互）
    // jump 排容器——初始静态渲染（快照），JS 轮询 /jumpbar 动态生长。
    // 容器始终存在（哪怕空）——否则轮询无处挂载
    let jump_inner = if jumps.len() > 1 {
        let mut inner = String::from("jump: ");
        for (label, url) in jumps {
            inner.push_str(&format!(
                "<a style=\"color:#8cf;text-decoration:none;padding:4px 6px\" href=\"{}\">{}</a> ",
                esc(url), esc(label)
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
         <body style=\"margin:0;background:#000\">{video}{hint3d}{upgrade_js}{jump_bar}\
         <div style=\"padding:8px\"><a style=\"color:#69f\" href=\"{src}\">{name_e}</a></div>\
         </body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, name: &str) -> Row {
        Row { id, name: name.into(), player_url: format!("/player/{id}"), badge: "HD", converting_pct: None }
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
        let html = player("x", "/f/1", DeviceKind::Vita, None, None, false, &[]);
        assert!(html.contains("onclick=\"this.play()\""), "Vita 起播 hack 必须在");
        let html2 = player("x", "/f/1", DeviceKind::Psp, None, None, false, &[]);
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

    #[test]
    fn converting_row_shows_progress() {
        // 新语义（v0.8.5）：badge 空+pct=队列转换占位——禁播无播放按钮
        let mut r = row(1, "film");
        r.badge = "";
        r.converting_pct = Some(42);
        let html = index(DeviceKind::N3ds, &[r], "http://x");
        assert!(html.contains("42%"), "转换中进度应显示");
        assert!(!html.contains("&#9654;"), "转换中不显示播放按钮");
    }

    #[test]
    fn live_row_stays_tappable_with_pct() {
        // 边转边播语义：live+pct 行必须可点（转码中恰恰是可播的），pct 作徽标后缀
        let mut r = row(1, "film");
        r.badge = "live";
        r.converting_pct = Some(42);
        let html = index(DeviceKind::N3ds, &[r], "http://x");
        assert!(html.contains("live 42%"), "live pct 徽标: {html}");
        assert!(html.contains("&#9654;"), "live 行必须可播——禁播放按钮=边转边播死亡");
        // ready 终态——seek 承诺一眼可见
        let mut r2 = row(2, "film");
        r2.badge = "ready";
        r2.converting_pct = Some(100);
        let html2 = index(DeviceKind::N3ds, &[r2], "http://x");
        assert!(html2.contains("ready✓seek"), "ready 徽标: {html2}");
    }
}

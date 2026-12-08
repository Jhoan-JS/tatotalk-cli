use crate::config::CliProfile;
use crate::schema;

pub fn print_help(profile: &CliProfile) {
    let bin = &profile.bin_name;
    println!("TatoTalk CLI (Rust 纯协议原生版本，无 GUI 依赖)\n");
    println!("用法:");
    println!("  {} [全局选项] <子命令> [参数...]\n", bin);
    println!("全局选项:");
    println!("  --json                输出机器可读的 JSON 格式");
    println!("  --proxy <host:port>   指定 SOCKS5 代理 (或设为 none 强制直连)");
    println!("  --dc <host:port>      指定连接的 DC 端点 (跨 DC 取文件时需要)");
    println!("  --tz <±HH:MM>         显示时区，默认 +08:00（如 --tz +00:00 / --tz -05:00）");
    println!("  --help, -h            打印帮助信息\n");
    println!("可用子命令:");
    println!("  status                查看协议连接与账号状态 (pts/qts/salt/dc/self)");
    println!("  resolve <名称>        按显示名或用户名解析 Peer (如 'Demo Group')");
    println!("  dialogs               列出会话列表，含群名/用户名 (--limit N)");
    println!("  groups                统计与列出已加入的群组与频道");
    println!("  chatinfo --peer <会话> 会话详情（名字/成员数/最近活跃/about）");
    println!("  members --peer <群>   群成员列表 [--limit N]");
    println!("  pinned                置顶会话列表");
    println!("  unread                未读汇总（按会话）");
    println!("  mentions --peer <群>  @我 的未读消息 [--limit N]");
    println!("  read --peer <会话>    标记已读 [--max-id N]（省略 max-id 表示全部已读）");
    println!("  readall               一键已读全部未读会话（含 @提醒）");
    println!("  history               读取历史消息 (--peer <名/ID> --limit N [--offset-id <real_id>] [--from <user_id>]");
    println!("                        [--since \"YYYY-MM-DD[ HH:MM]\"] [--until 同左] [--days N])");
    println!("  digest                跨会话拉取最近发言 (--from <user_id> --days N --per-chat N --chats N --chat <名/ID>)");
    println!("  get --peer <会话> --id <real_id>    取单条消息（带发送者名字）");
    println!("  export --peer <会话> --out <文件>   自动翻页导出整段历史到文件");
    println!("                        [--format txt|md|json|jsonl] [--max N] [--days N] [--since 日期] [--until 日期] [--from user_id]");
    println!("  search                搜索消息关键字 (--query <关键字> [--peer <名/ID>])，不传 --peer 则全局搜索");
    println!("  send                  发送文本消息 (--peer <名/ID> --text <内容> | --text-file <路径> | --stdin) [--reply-to <real_id>]");
    println!("  edit                  编辑已有消息 (--peer <名/ID> --id <ID> --text <新内容>)");
    println!("  delete                撤回/删除消息 (--peer <名/ID> --id <ID>[,<ID2>...])，支持批量");
    println!("  forward               转发消息到另一会话 (--peer <源> --id <ID>[,<ID2>...] --to <目标>)");
    println!("  pin                   置顶/取消置顶群消息 (--peer <群> --id <real_id> [--unpin] [--silent])");
    println!("  set-photo             设置频道/群组头像 (--peer <频道> --file <图片路径>)");
    println!("  send-photo            上传并发送本地图片 (--peer <名/ID> --file <路径> [--caption <说明>])");
    println!("  send-media            上传并发送任意本地文件 (同 send-photo，通用文件入口)");
    println!("  download              下载消息里的图片/文件 (--peer <名/ID> --id <real_id> [--out <路径>])");
    println!("  save                  批量按日期保存媒体 (--peer <名/ID> [--id N ...] [--limit N] [--since 日期] [--dated] [--dir 路径])");
    println!("  draft                 查看草稿状态；传 --text 时写入系统剪贴板");
    println!("  watch                 实时轮询监听新消息 (--peer <名/ID> [--from <user_id>] --interval S --timeout S | --all [--log])");
    println!("  daemon                常驻后台采集：消息入本地日志（防撤回基线）+ 本地 RPC 复用");
    println!("                        [--interval N] [--sweep N] [--watch-ids id1,id2] [--autostart|--autostart-remove]");
    println!("  feed                  查看 daemon 采集的实时发言流 [--last N] [--since-ts N]");
    println!("  revoke                防撤回/编辑对照：本地日志 vs 服务器 (--peer <会话> | --all) [--limit N]");
    println!("  events                查看 daemon 巡检自动发现的撤回/编辑事件 [--peer 会话] [--last N]");
    println!("  live                  观察对方实时输入/上传状态 [--seconds S] [--direct]");
    println!("  typing                广播本端输入/上传状态 (--peer <名/ID> [--upload])");
    println!("  diff                  增量状态观察（updates.getDifference）[--seconds S] [--pts N]");
    println!("  rpc                   调用任意逆向方法 (<METHOD> [--peer <名/ID>] [--arg k=v]...)");
    println!("  schema [关键词]       搜索/列出全部 1280 个逆向构造器定义");
}


pub(super) fn run_schema(sub_args: &[String], bin: &str) {
    let total = schema::RPC_METHODS.len();
    let kw = sub_args.first().map(|s| s.to_lowercase()).unwrap_or_default();
    if kw.is_empty() {
        println!("TatoTalk RPC schema 包含 {} 个逆向方法构造器", total);
        for m in schema::RPC_METHODS.iter().take(20) {
            println!("  0x{:08X}  {}", m.ctor, m.name);
        }
        println!("  ... 还有 {} 个方法省略（用 {} schema <关键词> 按名搜索）", total.saturating_sub(20), bin);
    } else {
        let matches: Vec<_> = schema::RPC_METHODS
            .iter()
            .filter(|m| m.name.to_lowercase().contains(&kw))
            .collect();
        println!("schema 匹配 '{}' 的方法 {} 个（共 {} 个）：", kw, matches.len(), total);
        for m in matches.iter().take(60) {
            println!("  0x{:08X}  {}", m.ctor, m.name);
        }
        if matches.len() > 60 {
            println!("  ... 还有 {} 个", matches.len() - 60);
        }
    }
}

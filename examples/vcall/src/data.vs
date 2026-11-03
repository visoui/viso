// The address book, conversations, messages and moments the app starts
// from, all made up, in Chinese and English as friends write them.

import model::{Person, Chat, Message, MessageKind, Moment, Comment, DAY}

// A stamp on the fake calendar: `day` from 1 October 2026, at `h:m`.
fn at(day: I64, h: I64, m: I64) -> I64 {
    day * DAY + h * 60 + m
}

export fn people() -> List<Person> {
    [
        Person { id: 1, name: "Alice Chen", initial: "A", vid: "alice_c", region: "Shanghai", signature: "Coffee first, pixels second." },
        Person { id: 2, name: "张伟", initial: "Z", vid: "zhangwei88", region: "北京 海淀", signature: "山不过来，我就过去。" },
        Person { id: 3, name: "李娜", initial: "L", vid: "lina_photo", region: "杭州", signature: "拍照的人不怕起早" },
        Person { id: 4, name: "Ben Carter", initial: "B", vid: "bencarter", region: "London", signature: "Probably cycling." },
        Person { id: 5, name: "王芳", initial: "W", vid: "wangfang", region: "成都", signature: "火锅是一种生活方式" },
        Person { id: 6, name: "Emma Wilson", initial: "E", vid: "emmaw", region: "Melbourne", signature: "Reading, always." },
        Person { id: 7, name: "刘洋", initial: "L", vid: "liuyang_run", region: "深圳", signature: "每天五公里" },
        Person { id: 8, name: "妈妈", initial: "M", vid: "mama1962", region: "苏州", signature: "家和万事兴" },
        Person { id: 9, name: "赵磊", initial: "Z", vid: "zhaolei", region: "北京 朝阳", signature: "" },
        Person { id: 10, name: "Grace Kim", initial: "G", vid: "gracek", region: "Seoul", signature: "Design is how it works." },
        Person { id: 11, name: "孙悦", initial: "S", vid: "sunyue", region: "南京", signature: "慢慢来，比较快" },
        Person { id: 12, name: "David Müller", initial: "D", vid: "dmueller", region: "Berlin", signature: "Ordnung muss sein." },
        Person { id: 13, name: "黄静", initial: "H", vid: "huangjing", region: "广州", signature: "早茶约吗" },
        Person { id: 14, name: "Olivia Park", initial: "O", vid: "oliviap", region: "Vancouver", signature: "" },
        Person { id: 15, name: "周可", initial: "Z", vid: "zhouke", region: "武汉", signature: "热干面续命" },
        Person { id: 16, name: "Kenji Sato", initial: "K", vid: "kenji_s", region: "Tokyo", signature: "一期一会" },
        Person { id: 17, name: "陈思远", initial: "C", vid: "chensy", region: "厦门", signature: "海边的风" },
        Person { id: 18, name: "林小雨", initial: "L", vid: "xiaoyu", region: "台北", signature: "下雨天也很好" },
        Person { id: 19, name: "Noah Brown", initial: "N", vid: "noahb", region: "Toronto", signature: "Go Leafs." },
        Person { id: 20, name: "吴涛", initial: "W", vid: "wutao", region: "西安", signature: "" },
        Person { id: 21, name: "何敏", initial: "H", vid: "hemin", region: "长沙", signature: "保持好奇" },
        Person { id: 22, name: "Tom Rivera", initial: "T", vid: "tomr", region: "Austin", signature: "Tacos > everything" },
        Person { id: 23, name: "杨帆", initial: "Y", vid: "yangfan", region: "青岛", signature: "一帆风顺" },
        Person { id: 24, name: "24h 便利店", initial: "#", vid: "store24", region: "", signature: "随时为您服务" },
        Person { id: 90, name: "vcall Team", initial: "V", vid: "vcall", official: true, signature: "News and tips from vcall." },
    ]
}

export fn chats() -> List<Chat> {
    [
        Chat { id: 1, title: "vcall Team", peer: 90, pinned: true, unread: 1 },
        Chat { id: 2, title: "妈妈", peer: 8, pinned: true },
        Chat { id: 3, title: "周末爬山 Weekend Hikers", members: [2, 3, 7, 9, 4], unread: 0 },
        Chat { id: 4, title: "Alice Chen", peer: 1, unread: 2 },
        Chat { id: 5, title: "产品设计组 Design", members: [10, 1, 11, 12, 21], muted: true, unread: 23 },
        Chat { id: 6, title: "Ben Carter", peer: 4 },
        Chat { id: 7, title: "张伟", peer: 2, unread: 1 },
        Chat { id: 8, title: "Emma Wilson", peer: 6 },
        Chat { id: 9, title: "相亲相爱一家人", members: [8, 5, 20, 23], muted: true, unread: 5 },
        Chat { id: 10, title: "Kenji Sato", peer: 16 },
        Chat { id: 11, title: "李娜", peer: 3 },
        Chat { id: 12, title: "Grace Kim", peer: 10 },
        Chat { id: 13, title: "刘洋", peer: 7 },
        Chat { id: 14, title: "黄静", peer: 13 },
    ]
}

fn text(id: I64, chat: I64, author: I64, stamp: I64, body: String) -> Message {
    Message { id: id, chat: chat, author: author, stamp: stamp, text: body }
}

fn picture(id: I64, chat: I64, author: I64, stamp: I64, art: SvgAsset) -> Message {
    Message { id: id, chat: chat, author: author, stamp: stamp, kind: MessageKind::picture, picture: Option::Some(art) }
}

fn voice(id: I64, chat: I64, author: I64, stamp: I64, seconds: I64) -> Message {
    Message { id: id, chat: chat, author: author, stamp: stamp, kind: MessageKind::voice, seconds: seconds }
}

export fn messages() -> List<Message> {
    [
        // vcall Team
        Message { id: 1, chat: 1, author: 90, stamp: at(20, 9, 0), kind: MessageKind::notice, text: "Welcome to vcall! Your chats stay on this device." },
        text(2, 1, 90, at(20, 9, 1), "Tip: press Enter to send, and tap ☺ for emoji."),
        text(3, 1, 90, at(33, 8, 30), "New this week: dark mode follows your system, or pick it yourself on the Me page."),

        // 妈妈
        text(10, 2, 8, at(32, 18, 2), "周末回家吃饭吗？"),
        text(11, 2, 0, at(32, 18, 20), "回！想吃红烧肉 😋"),
        text(12, 2, 8, at(32, 18, 21), "好，给你做。天冷了多穿点"),
        voice(13, 2, 8, at(32, 18, 23), 9),
        text(14, 2, 0, at(32, 18, 30), "知道啦，妈妈也注意身体"),
        text(15, 2, 8, at(33, 12, 5), "记得带伞，明天有雨 ☔"),

        // 周末爬山 Weekend Hikers
        text(20, 3, 2, at(31, 20, 10), "这周六去香山？早上七点西门集合"),
        text(21, 3, 3, at(31, 20, 12), "我可以！带上相机 📷"),
        text(22, 3, 4, at(31, 20, 15), "Count me in. Is the trail muddy after the rain?"),
        text(23, 3, 7, at(31, 20, 16), "应该还好，北坡那段注意一点"),
        text(24, 3, 0, at(31, 20, 30), "我也去，帮大家带点水和能量棒"),
        text(25, 3, 9, at(31, 21, 2), "+1，我开车，能带三个人"),
        picture(26, 3, 3, at(32, 7, 45), asset("photos/peak.svg")),
        text(27, 3, 3, at(32, 7, 46), "上周拍的，红叶已经很好看了"),
        text(28, 3, 4, at(32, 7, 50), "Wow, that view! 🍁"),
        text(29, 3, 2, at(33, 9, 12), "天气预报说周六晴，10–18°C，大家多带一件外套"),
        text(30, 3, 0, at(33, 9, 20), "收到 👍"),
        text(31, 3, 7, at(33, 13, 58), "我订了山脚那家面馆，下山后一起吃"),

        // Alice Chen
        text(40, 4, 1, at(32, 16, 0), "Did you get a chance to look at the onboarding mockups?"),
        text(41, 4, 0, at(32, 16, 24), "Yes! The second flow reads much better. The empty states are lovely."),
        text(42, 4, 1, at(32, 16, 25), "Yay 🎉 I'll clean up the icons tonight"),
        picture(43, 4, 1, at(33, 10, 2), asset("photos/coffee.svg")),
        text(44, 4, 1, at(33, 10, 2), "Fuel for today's review ☕"),
        text(45, 4, 0, at(33, 10, 15), "Haha, save me one. 我们两点开会？"),
        text(46, 4, 1, at(33, 14, 31), "可以！I'll share my screen."),
        text(47, 4, 1, at(33, 14, 32), "Also, lunch tomorrow? 那家新开的拉面 🍜"),

        // 产品设计组 Design
        text(50, 5, 10, at(33, 11, 0), "Updated the color tokens in the shared file."),
        text(51, 5, 11, at(33, 11, 5), "按钮的圆角统一成 8dp 了吗？"),
        text(52, 5, 12, at(33, 11, 9), "Ja, and the dark palette passes contrast now."),
        text(53, 5, 21, at(33, 13, 40), "下午评审改到三点，会议室 4B"),

        // Ben Carter
        text(60, 6, 4, at(30, 19, 0), "Great ride today, 60 km along the river."),
        picture(61, 6, 4, at(30, 19, 1), asset("photos/river.svg")),
        text(62, 6, 0, at(30, 19, 30), "Looks amazing. Next time I'm joining!"),

        // 张伟
        text(70, 7, 2, at(33, 12, 40), "下午有空吗？想请教一下 Rust 的生命周期 😅"),

        // Emma Wilson
        text(80, 8, 6, at(29, 21, 15), "Just finished the book you recommended. That ending!"),
        text(81, 8, 0, at(29, 21, 40), "Right?! I couldn't sleep after it."),
        text(82, 8, 6, at(29, 21, 42), "Send me another one 📚"),

        // 相亲相爱一家人
        text(90, 9, 23, at(33, 7, 30), "早上好 🌞"),
        picture(91, 9, 5, at(33, 8, 2), asset("photos/flowers.svg")),
        text(92, 9, 5, at(33, 8, 3), "阳台的花开了"),
        text(93, 9, 8, at(33, 8, 10), "真好看！"),
        text(94, 9, 20, at(33, 12, 15), "晚上视频？"),

        // Kenji Sato
        text(100, 10, 16, at(27, 10, 0), "来月、上海に行きます！Any food recommendations?"),
        text(101, 10, 0, at(27, 10, 30), "小笼包 at the old town, definitely. I'll send a list."),

        // 李娜
        picture(110, 11, 3, at(28, 17, 20), asset("photos/city.svg")),
        text(111, 11, 3, at(28, 17, 21), "外滩的晚霞"),
        text(112, 11, 0, at(28, 17, 40), "太美了，壁纸已换"),

        // Grace Kim
        text(120, 12, 10, at(18, 15, 0), "Thanks for the feedback on the deck 🙏"),

        // 刘洋
        text(130, 13, 7, at(25, 6, 50), "今天配速五分二十，破纪录了"),
        text(131, 13, 0, at(25, 7, 30), "厉害！🏃"),

        // 黄静
        text(140, 14, 13, at(12, 10, 0), "下次来广州一定要喝早茶"),
        text(141, 14, 0, at(12, 10, 5), "一言为定！虾饺我包了"),
    ]
}

export fn moments() -> List<Moment> {
    [
        Moment {
            id: 1
            author: 3
            text: "清晨的香山，雾还没散。早起是值得的。"
            pictures: [asset("photos/peak.svg"), asset("photos/lake.svg"), asset("photos/sunrise.svg")]
            stamp: at(33, 8, 5)
            place: "北京 · 香山公园"
            likes: ["张伟", "Ben Carter", "刘洋"]
            comments: [
                Comment { author: "张伟", text: "周六就看你的了 📷" },
                Comment { author: "Ben Carter", text: "Stunning!" },
            ]
        },
        Moment {
            id: 2
            author: 1
            text: "New desk setup, finally. Plants make everything better 🌿"
            pictures: [asset("photos/desk.svg")]
            stamp: at(33, 11, 20)
            likes: ["Grace Kim", "Emma Wilson"]
        },
        Moment {
            id: 3
            author: 5
            text: "成都的秋天，就是一顿火锅的距离 🍲"
            pictures: [asset("photos/hotpot.svg"), asset("photos/flowers.svg")]
            stamp: at(32, 20, 40)
            place: "成都 · 玉林路"
            comments: [Comment { author: "黄静", text: "馋了！" }]
        },
        Moment {
            id: 4
            author: 4
            text: "Sunday ride along the Thames. 60 km and one flat tyre."
            pictures: [asset("photos/river.svg")]
            stamp: at(30, 19, 5)
            likes: ["Noah Brown"]
        },
        Moment {
            id: 5
            author: 16
            text: "夜の東京。The city never sleeps."
            pictures: [asset("photos/city.svg"), asset("photos/night.svg")]
            stamp: at(29, 23, 10)
            place: "Tokyo · Shibuya"
            likes: ["Alice Chen", "李娜", "Olivia Park", "David Müller"]
        },
        Moment {
            id: 6
            author: 7
            text: "第一个半马，完赛！感谢一路加油的朋友们 🏅"
            stamp: at(26, 12, 0)
            likes: ["张伟", "孙悦"]
            comments: [Comment { author: "孙悦", text: "太强了！" }, Comment { author: "吴涛", text: "下次带我" }]
        },
    ]
}

// What a friend says back, the `n`th time the user writes.
export fn reply(n: I64) -> String {
    match n % 6 {
        0 => "好的，没问题 👌"
        1 => "Sounds good!"
        2 => "哈哈哈 😂"
        3 => "Let me check and get back to you."
        4 => "收到～"
        _ => "👍"
    }
}

// The emoji the panel offers.
export fn emoji() -> List<String> {
    [
        "😀", "😂", "🥹", "😊", "😍", "😘", "😎", "🤔", "😅", "😭", "😡", "😴",
        "🥳", "🤗", "🙏", "👍", "👏", "💪", "👌", "✌️", "❤️", "🔥", "🎉", "🌹",
        "☕", "🍜", "🍲", "🍺", "🎂", "🌞", "🌙", "⭐", "☔", "🍁", "📷", "🏃",
    ]
}

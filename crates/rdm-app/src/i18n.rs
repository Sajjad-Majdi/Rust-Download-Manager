//! Every text of the app in English and short standard written Persian.

use crate::fmt::Lang;

macro_rules! strings {
    ($($k:ident: $en:expr, $fa:expr;)*) => {
        pub struct T {
            $(pub $k: &'static str,)*
            /// Saturday first (the engine's order).
            pub week: [&'static str; 7],
            pub week_long: [&'static str; 7],
            pub kinds: [&'static str; 7],
            pub accents: [&'static str; 8],
        }
        static EN: T = T {
            $($k: $en,)*
            week: ["Sa", "Su", "Mo", "Tu", "We", "Th", "Fr"],
            week_long: ["Sat", "Sun", "Mon", "Tue", "Wed", "Thu", "Fri"],
            kinds: ["Videos", "Music", "Documents", "Archives", "Programs", "Images", "Other"],
            accents: ["Turquoise", "Blue", "Violet", "Rose", "Coral", "Amber", "Green", "Slate"],
        };
        static FA: T = T {
            $($k: $fa,)*
            week: ["ش", "ی", "د", "س", "چ", "پ", "ج"],
            week_long: ["شنبه", "یکشنبه", "دوشنبه", "سه‌شنبه", "چهارشنبه", "پنجشنبه", "جمعه"],
            kinds: ["ویدیو", "موسیقی", "سند", "فشرده", "برنامه", "تصویر", "دیگر"],
            accents: ["فیروزه‌ای", "آبی", "بنفش", "سرخابی", "مرجانی", "کهربایی", "سبز", "خاکستری"],
        };
    };
}

strings! {
    now: "Now", "اکنون";
    downloading: "Downloading", "در حال دانلود";
    waiting_g: "Waiting", "در صف";
    attention: "Needs attention", "نیازمند رسیدگی";
    none: "None", "بدون سقف";
    set: "Set", "ثبت";
    paused_btn: "Paused", "متوقف";
    limit_word: "limit", "سقف";
    use_link: "Use", "استفاده";
    connect_browser: "Connect the browser", "اتصال به مرورگر";
    all_done: "all done", "پایان همه";
    later: "Later", "بعداً";
    history: "History", "تاریخچه";
    search: "Search", "جستجو";
    settings: "Settings", "تنظیمات";
    nav_close: "Collapse sidebar", "بستن ستون کناری";
    nav_open: "Expand sidebar", "باز کردن ستون کناری";
    minimize: "Minimize", "کوچک کردن";
    maximize: "Maximize", "بزرگ کردن";
    restore: "Restore", "اندازه قبلی";
    close: "Close", "بستن";
    back: "Back", "بازگشت";

    // speed
    pause_all: "Pause all", "توقف همه";
    no_limit: "No limit", "بدون محدودیت";
    limit: "Speed limit", "محدودیت سرعت";
    own_value: "Own value", "مقدار دلخواه";

    // actions
    pause: "Pause", "توقف";
    resume: "Resume", "ادامه";
    start_now: "Start now", "شروع";
    retry: "Try again", "تلاش دوباره";
    new_link: "New link", "لینک تازه";
    open: "Open", "باز کردن";
    folder_show: "Show in folder", "نمایش در پوشه";
    again: "Download again", "دانلود دوباره";
    rename: "Rename", "تغییر نام";
    copy_link: "Copy link", "کپی لینک";
    checksum: "Checksum", "چک‌سام";
    verify: "Verify", "بررسی";
    details: "Details", "جزئیات";
    to_queue: "Move to queue", "انتقال به صف";
    first: "Move to front", "انتقال به اول صف";
    last: "Move to end", "انتقال به آخر صف";
    remove: "Remove", "حذف";
    remove_file: "Remove with file", "حذف همراه فایل";
    select_all: "Select all", "انتخاب همه";
    more: "More", "بیشتر";
    selected: "selected", "انتخاب‌شده";
    undo: "Undo", "برگرداندن";
    removed: "Removed", "حذف شد";
    removed_n: "removed", "مورد حذف شد";
    copied_plain: "Copied", "کپی شد";
    copied: "Link copied", "لینک کپی شد";
    cleared: "Cleared, files stay", "پاک شد، فایل‌ها می‌مانند";
    cancel: "Cancel", "انصراف";

    // states
    connecting: "Connecting", "در حال اتصال";
    saving: "Saving the file", "ذخیره فایل";
    checking: "Checking the file", "بررسی فایل";
    waiting: "Waiting", "در انتظار";
    next_in_line: "Next in line", "نفر بعدی صف";
    in_line: "in line", "در صف";
    paused: "Paused", "متوقف";
    paused_at: "Paused at", "متوقف در";
    planned: "Planned", "برنامه‌ریزی‌شده";
    starts_at: "Starts", "شروع";
    file_missing: "File is gone", "فایل پیدا نشد";
    left_part: "left", "مانده";
    average: "average speed", "میانگین سرعت";
    took: "download time", "مدت دانلود";
    version: "Version", "نسخه";
    up_check: "Check for updates", "بررسی به‌روزرسانی";
    up_checking: "Checking", "در حال بررسی";
    up_newest: "This is the newest version", "این آخرین نسخه است";
    up_unreachable: "Update server not reached", "سرور به‌روزرسانی در دسترس نیست";
    up_unverified: "The update could not be verified", "درستی به‌روزرسانی تأیید نشد";
    up_ready: "is ready", "آماده است";
    up_get: "Update", "به‌روزرسانی";
    up_getting: "Downloading the update", "در حال دانلود به‌روزرسانی";
    up_installing: "Installing, RDM starts again", "در حال نصب، RDM دوباره باز می‌شود";
    up_failed: "The update did not work", "به‌روزرسانی انجام نشد";
    by: "by", "افزوده";
    of: "of", "از";
    try_word: "Try", "تلاش";
    unknown_size: "Unknown size", "حجم نامشخص";
    checksum_ok: "Checksum matches", "چک‌سام درست است";
    checksum_bad: "Checksum does not match", "چک‌سام نادرست است";
    checksum_form: "Not a checksum", "چک‌سام معتبر نیست";

    why_network: "No connection", "اتصال برقرار نیست";
    why_server: "The server has a problem", "سرور مشکل دارد";
    why_expired: "The link has expired", "لینک منقضی شده";
    why_not_found: "The file is not there", "فایل در سرور نیست";
    why_login: "The site wants a login", "سایت ورود می‌خواهد";
    why_disk: "Cannot write to the disk", "نوشتن روی دیسک ممکن نیست";
    why_disk_full: "The disk is full", "دیسک پر است";
    why_changed: "The file changed on the server", "فایل در سرور تغییر کرده";
    why_checksum: "Checksum does not match", "چک‌سام نادرست است";
    why_web_page: "A web page came, not the file", "به جای فایل، صفحه وب رسید";
    why_other: "Something went wrong", "خطایی رخ داد";

    // adding
    paste_link: "Paste a link", "چسباندن لینک";
    add_link: "Add a link", "افزودن لینک";
    drop_here: "Drop the link", "لینک را رها کنید";
    link: "Link", "لینک";
    links: "links", "لینک";
    name: "Name", "نام";
    folder: "Folder", "پوشه";
    free: "free", "آزاد";
    can_resume: "Can resume", "ادامه‌پذیر";
    no_resume: "Cannot resume", "ادامه‌ناپذیر";
    asking: "Asking the server", "پرسش از سرور";
    no_answer: "No answer from the server", "سرور پاسخ نداد";
    connections: "Connections", "اتصال‌ها";
    start: "Start", "شروع";
    add_paused: "Add paused", "افزودن متوقف";
    here_already: "Already here", "از قبل موجود است";
    show_it: "Show", "نمایش";
    not_link: "This is not a link", "این لینک نیست";
    not_enough: "Not enough free space", "فضای آزاد کافی نیست";
    by_type: "By type", "بر پایه نوع";
    choose_folder: "Choose folder", "انتخاب پوشه";
    auto: "Automatic", "خودکار";
    all_links: "All", "همه";
    to_browser: "Back to browser", "بازگشت به مرورگر";
    browser_gave_up: "The browser took it back", "مرورگر آن را پس گرفت";
    from: "from", "از";

    // pausing something that cannot resume
    pause_warn: "This one cannot resume. After a pause it starts from zero.", "این دانلود ادامه‌پذیر نیست. پس از توقف از صفر شروع می‌شود.";
    pause_anyway: "Pause anyway", "توقف";
    keep_going: "Keep going", "ادامه دانلود";

    // later
    every_day: "Every day", "هر روز";
    schedule: "Daily window", "بازه روزانه";
    schedule_off: "Off", "خاموش";
    until_empty: "Until done", "تا پایان لیست";
    end_time: "End time", "ساعت پایان";
    at_end: "At the end", "در پایان";
    end_nothing: "Nothing", "هیچ";
    end_sleep: "Sleep", "خواب";
    end_shutdown: "Shut down", "خاموش کردن";
    end_exit: "Close RDM", "بستن RDM";
    start_list: "Start queue", "شروع صف";
    stop_list: "Stop queue", "توقف صف";
    total_limit: "Total speed limit", "سقف سرعت کل";
    main_queue: "Main queue", "صف اصلی";
    queue: "Queue", "صف";
    new_queue: "New queue", "صف تازه";
    queue_name: "Name", "نام";
    queue_max: "At the same time", "هم‌زمان";
    delete_queue: "Delete queue", "حذف صف";
    delete_to_main: "Delete queue, its downloads go to Main queue", "حذف صف، دانلودها به صف اصلی بروند";
    sections: "Group each queue by state", "دسته‌بندی هر صف بر اساس وضعیت";
    done_here: "Finished", "تمام‌شده‌ها";
    queue_gone: "Queue deleted", "صف حذف شد";
    queue_settings: "Queue settings", "تنظیمات صف";
    queue_name_taken: "This name is taken", "این نام گرفته شده";

    // finished
    today: "Today", "امروز";
    yesterday: "Yesterday", "دیروز";
    this_week: "This week", "این هفته";
    earlier: "Earlier", "قدیمی‌تر";
    by_day: "By day", "بر پایه روز";
    by_size: "By size", "بر پایه حجم";
    by_name: "By name", "بر پایه نام";
    clear: "Clear", "پاک کردن";
    fin_empty: "History is empty", "تاریخچه خالی است";
    no_match: "No match", "نتیجه‌ای نیست";
    clear_search: "Clear search", "پاک کردن جستجو";

    // settings
    general: "General", "عمومی";
    downloads: "Downloads", "دانلود";
    browser: "Browser", "مرورگر";
    network: "Network", "شبکه";
    advanced: "Advanced", "پیشرفته";
    language: "Language", "زبان";
    theme: "Theme", "پوسته";
    system: "System", "سیستم";
    light: "Light", "روشن";
    dark: "Dark", "تیره";
    accent: "Colour", "رنگ";
    autostart: "Start with Windows", "اجرا با ویندوز";
    keep_tray: "Close to the tray", "بستن به سینی سیستم";
    notify: "Notifications", "اعلان‌ها";
    n_finished: "Finished", "تمام شد";
    n_failed: "Failed", "ناموفق";
    n_later: "Queue done", "پایان صف";
    n_caught: "Download taken from the browser", "دانلود گرفته‌شده از مرورگر";
    note_head: "Downloading with RDM", "دانلود با RDM";
    dl_folder: "Download folder", "پوشه دانلود";
    by_folder: "A folder for each type", "پوشه جدا برای هر نوع";
    sort_type: "Sort into folders by type", "پوشه جدا برای هر نوع";
    types: "Folders and their file types", "پوشه‌ها و نوع فایل‌های هر کدام";
    type_add: "New folder", "پوشه تازه";
    type_del: "Delete", "حذف";
    type_default: "Defaults", "پیش‌فرض‌ها";
    type_reset: "Default folders are back", "پوشه‌های پیش‌فرض برگشتند";
    at_once: "At the same time", "دانلود همزمان";
    per_download: "Connections per download", "اتصال برای هر دانلود";
    resume_start: "Continue when RDM starts", "ادامه هنگام اجرا";
    auto_retry: "Try again by itself", "تلاش دوباره خودکار";
    tries: "Tries", "تعداد تلاش";
    unlimited: "Unlimited", "نامحدود";
    keep_awake: "Keep the PC awake", "بیدار ماندن رایانه";
    connected: "Connected", "متصل";
    not_connected: "Not connected", "متصل نیست";
    connect: "Connect", "اتصال";
    catch_on: "Take browser downloads", "گرفتن دانلودهای مرورگر";
    ask_each: "Ask before each download", "پرسش پیش از هر دانلود";
    step1: "Copy the address and open it in the browser", "نشانی را کپی و در مرورگر باز کنید";
    step2: "Switch on Developer mode", "Developer mode را روشن کنید";
    step3: "Drag this folder onto the page", "این پوشه را روی صفحه بکشید";
    agents: "Agents", "ایجنت‌ها";
    agent_give: "Give this to your AI agent to download with RDM", "این متن را به ایجنت خود بدهید تا با RDM دانلود کند";
    show_all: "Show all", "نمایش همه";
    show_less: "Show less", "نمایش کمتر";
    copy: "Copy", "کپی";
    open_folder: "Open folder", "باز کردن پوشه";
    ext_missing: "The extension folder is missing. Install RDM again.", "پوشه افزونه پیدا نشد. RDM را دوباره نصب کنید.";
    proxy: "Proxy", "پروکسی";
    direct: "Direct", "مستقیم";
    host: "Host", "میزبان";
    port: "Port", "درگاه";
    user: "User", "کاربر";
    password: "Password", "گذرواژه";
    test: "Test", "آزمایش";
    testing: "Testing", "در حال آزمایش";
    test_ok: "Works", "کار می‌کند";
    test_bad: "No connection through the proxy", "از راه پروکسی اتصالی نیست";
    host_bad: "The host is missing", "میزبان خالی است";
    port_bad: "1 to 65535", "۱ تا ۶۵۵۳۵";
    smart_route: "Proxy only for filtered sites", "پروکسی فقط برای سایت‌های فیلترشده";
    min_part: "Smallest part", "کوچک‌ترین بخش";
    net_tries: "Tries per connection", "تلاش هر اتصال";
    timeout: "Wait for an answer", "انتظار برای پاسخ";
    save_every: "Save progress every", "ذخیره پیشرفت هر";
    seconds: "s", "ثانیه";
    user_agent: "User agent", "User agent";
    log_file: "Log file", "فایل گزارش";
    restore_def: "Restore defaults", "بازگشت به پیش‌فرض";

    // tray and notifications
    open_rdm: "Open RDM", "باز کردن RDM";
    quit: "Quit", "خروج";
    nothing_runs: "Nothing is downloading", "دانلودی در جریان نیست";
    tray_note: "RDM keeps working here", "RDM اینجا به کار ادامه می‌دهد";
    done: "Finished", "تمام شد";
    downloading_name: "Downloading", "در حال دانلود";
    later_summary: "Queue finished", "صف تمام شد";
    downloading_n: "downloading", "در حال دانلود";
    failed_n: "failed", "ناموفق";
    finished_n: "finished", "تمام‌شده";

    // edit menu
    m_undo: "Undo", "برگرداندن";
    m_cut: "Cut", "برش";
    m_copy: "Copy", "کپی";
    m_paste: "Paste", "چسباندن";
    m_delete: "Delete", "پاک کردن";
    m_all: "Select all", "انتخاب همه";

    // details
    added: "Added", "افزوده";
    src_user: "by you", "دستی";
    src_browser: "from the browser", "از مرورگر";
    src_cli: "from the command line", "از خط فرمان";
    src_agent: "by", "توسط";
    size: "Size", "حجم";
    working: "working", "فعال";
    err_empty_name: "The name is empty", "نام خالی است";
}

pub fn tr(lang: Lang) -> &'static T {
    if lang.fa() { &FA } else { &EN }
}

/// Place of a category in `T::kinds`.
pub fn kind_index(cat: &str) -> usize {
    match cat {
        "video" => 0,
        "music" => 1,
        "document" => 2,
        "archive" => 3,
        "program" => 4,
        "image" => 5,
        _ => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persian_has_no_middle_dot_and_no_banned_word() {
        let all = [FA.pause_warn, FA.step1, FA.step2, FA.step3, FA.smart_route, FA.cleared, FA.why_web_page];
        for s in all {
            assert!(!s.contains('·') && !s.contains("ویژگی"), "{s}");
        }
        assert_eq!(kind_index("program"), 4);
    }
}

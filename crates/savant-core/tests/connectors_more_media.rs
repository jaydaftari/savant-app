#![allow(clippy::unwrap_used)]

//! LinkedIn, Reddit, Netflix, Goodreads, Letterboxd, Kindle and bookmark exports, end to end: the
//! file a person downloads, through `connectors::import`, to documents an AI app can search.

mod common;

use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};

/// How many files under `folder` mention `text`.
fn files_mentioning(drive: &savant_core::Drive, folder: &str, text: &str) -> Vec<String> {
    let opts = GrepOptions { path: common::p(folder), ..GrepOptions::new(text) };
    let hits = tools::grep(drive, &savant_core::Access::Owner, &opts).unwrap();
    let mut files: Vec<String> = hits.files().iter().map(ToString::to_string).collect();
    files.sort();
    files.dedup();
    files
}

const LINKEDIN_MESSAGES: &str = "\"CONVERSATION ID\",\"CONVERSATION TITLE\",\"FROM\",\"SENDER PROFILE URL\",\"TO\",\"RECIPIENT PROFILE URLS\",\"DATE\",\"SUBJECT\",\"CONTENT\",\"FOLDER\",\"ATTACHMENTS\",\"IS MESSAGE DRAFT\",\"IS CONVERSATION DRAFT\"\n\
2-abc==,,Sarah Chen,https://www.linkedin.com/in/sarahchen,Alex Morgan,https://www.linkedin.com/in/alexmorgan,2026-05-12 16:14:00 UTC,,\"Loved the demo. Can we talk about the seed round?\",INBOX,,No,No\n\
2-abc==,,Alex Morgan,https://www.linkedin.com/in/alexmorgan,Sarah Chen,https://www.linkedin.com/in/sarahchen,2026-05-12 17:02:00 UTC,,\"Absolutely, Thursday works.\",SENT,,No,No\n\
2-abc==,,Alex Morgan,https://www.linkedin.com/in/alexmorgan,Sarah Chen,https://www.linkedin.com/in/sarahchen,2026-05-12 17:05:00 UTC,,\"never sent\",DRAFTS,,Yes,No\n\
2-def==,Founders dinner,Priya Patel,https://www.linkedin.com/in/priya,\"Alex Morgan,Sam Lee\",\"https://www.linkedin.com/in/alexmorgan,https://www.linkedin.com/in/samlee\",2026-05-20 19:00:00 UTC,,Who's in for Friday?,INBOX,,No,No\n";

fn linkedin_export(dir: &std::path::Path, name: &str, messages: &str) -> std::path::PathBuf {
    zip(
        dir,
        name,
        &[
            (
                "Profile.csv",
                b"First Name,Last Name,Maiden Name,Address,Birth Date,Headline,Summary,Industry,Zip Code,Geo Location,Twitter Handles,Websites,Instant Messengers\n\
                  Alex,Morgan,,,,Founder at Savant,Building a private AI drive.,Software Development,,\"San Francisco, California, United States\",,,\n",
            ),
            ("Email Addresses.csv", b"Email Address,Confirmed,Primary,Updated On\nalex@gmail.com,Yes,Yes,2026-05-01\n"),
            (
                "Connections.csv",
                b"Notes:\n\"When exporting your connection data, you may notice that some of the email addresses are missing. You will only see email addresses for connections who have allowed their connections to see or download their email address.\"\n\n\
                  First Name,Last Name,URL,Email Address,Company,Position,Connected On\n\
                  Sarah,Chen,https://www.linkedin.com/in/sarahchen,,Northstar Ventures,Partner,12 May 2026\n\
                  Priya,Patel,https://www.linkedin.com/in/priya,priya@example.com,Acme,CTO,03 Jan 2025\n",
            ),
            (
                "Positions.csv",
                b"Company Name,Title,Description,Location,Started On,Finished On\nSavant,Founder,A private AI drive.,San Francisco,Jan 2026,\nAcme,Engineer,,Berlin,Mar 2020,Dec 2025\n",
            ),
            (
                "Education.csv",
                b"School Name,Start Date,End Date,Notes,Degree Name,Activities\nStanford University,2016,2020,,BS Computer Science,Rowing\n",
            ),
            ("Skills.csv", b"Name\nRust\nProduct Management\n"),
            ("messages.csv", messages.as_bytes()),
            (
                "Shares_252701747.csv",
                b"Date,ShareLink,ShareCommentary,SharedUrl,MediaUrl,Visibility\n2026-05-14 15:00:00,https://www.linkedin.com/feed/update/urn:li:share:1,\"We just opened the Savant beta: a private AI drive.\",https://savant.so,,MEMBER_NETWORK\n",
            ),
            (
                "Comments_252701747.csv",
                b"Date,Link,Message\n2026-05-15 10:30:00,https://www.linkedin.com/feed/update/urn:li:activity:2,\"Congrats on closing the seed round!\"\n",
            ),
            ("LearningCoachMessages.csv", b"No conversations found\n"),
        ],
    )
}

#[test]
fn live_linkedin_messages_join_the_exported_conversation_and_outlast_the_next_export() {
    use savant_core::ingest::linkedin::{LiveConversation, LiveMessage, file_live};
    let (dir, drive) = new_drive();
    let export = linkedin_export(dir.path(), "Basic_LinkedInDataExport_05-21-2026.zip", LINKEDIN_MESSAGES);
    connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    let base = "/work/linkedin/Alex Morgan";
    let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc);
    let message =
        |when: &str, from: &str, text: &str| LiveMessage { at: at(when), from: from.into(), text: text.into() };
    let live = vec![
        LiveConversation {
            id: "2-abc==".into(),
            title: String::new(),
            participants: vec!["Sarah Chen".into(), "Alex Morgan".into()],
            // One the export has already (the same second, sender and words), and a new one.
            messages: vec![
                message("2026-05-12T17:02:00Z", "Alex Morgan", "Absolutely,  Thursday works!"),
                message("2026-05-25T08:30:00Z", "Sarah Chen", "Sending the term sheet today."),
            ],
        },
        LiveConversation {
            id: "2-new==".into(),
            title: String::new(),
            participants: vec!["Sam Lee".into(), "Alex Morgan".into()],
            messages: vec![message("2026-05-26T10:00:00Z", "Sam Lee", "Congrats on the launch!")],
        },
    ];
    let mut report = savant_core::ingest::Report::default();
    file_live(&drive, "work", "Alex Morgan", "Alex Morgan", live, &mut report).unwrap();
    assert_eq!((report.added, report.updated), (1, 1), "{report:?}");
    let sarah = read(&drive, &format!("{base}/messages/Sarah Chen.md"));
    assert!(sarah.contains("messages: 3"), "{sarah}");
    assert_eq!(sarah.matches("Thursday works").count(), 1, "{sarah}");
    assert!(sarah.contains("**Sarah Chen** ·") && sarah.contains("Sending the term sheet today."), "{sarah}");
    let sam = read(&drive, &format!("{base}/messages/Sam Lee.md"));
    assert!(sam.contains("participants: [\"Sam Lee\"]") && sam.contains("conversation_id: \"2-new==\""), "{sam}");

    // The export again (the app brings each new archive in): what came in live stays.
    connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    let sarah = read(&drive, &format!("{base}/messages/Sarah Chen.md"));
    assert!(sarah.contains("messages: 3") && sarah.contains("Sending the term sheet today."), "{sarah}");
}

#[test]
fn a_linkedin_export_files_the_profile_connections_conversations_and_posts() {
    let (dir, drive) = new_drive();
    let export = linkedin_export(dir.path(), "Complete_LinkedInDataExport_05-21-2026.zip", LINKEDIN_MESSAGES);
    let report = connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/work/linkedin/Alex Morgan";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/comments/2026-05.md"),
            format!("{base}/connections.md"),
            format!("{base}/messages/Founders dinner.md"),
            format!("{base}/messages/Sarah Chen.md"),
            format!("{base}/posts/2026-05.md"),
            format!("{base}/profile.md"),
        ]
    );
    let connections = read(&drive, &format!("{base}/connections.md"));
    assert!(connections.contains("connections: 2"), "{connections}");
    assert!(
        connections.contains(
            "- [Sarah Chen](https://www.linkedin.com/in/sarahchen) — Partner, Northstar Ventures · connected 2026-05-12"
        ),
        "{connections}"
    );
    let profile = read(&drive, &format!("{base}/profile.md"));
    assert!(profile.contains("# Alex Morgan\n\nFounder at Savant"), "{profile}");
    assert!(profile.contains("### Founder — Savant\n\nJan 2026 – present · San Francisco"), "{profile}");
    assert!(profile.contains("## Skills\n\nRust · Product Management"), "{profile}");
    let sarah = read(&drive, &format!("{base}/messages/Sarah Chen.md"));
    assert!(sarah.contains("messages: 2") && sarah.contains("Absolutely, Thursday works."), "{sarah}");
    assert!(!sarah.contains("never sent"), "drafts were never sent");
    let dinner = read(&drive, &format!("{base}/messages/Founders dinner.md"));
    assert!(dinner.contains("participants: [\"Priya Patel\",\"Sam Lee\"]"), "{dinner}");
    assert!(read(&drive, &format!("{base}/posts/2026-05.md")).contains("We just opened the Savant beta"));

    // Searchable, and importing it again changes nothing.
    assert_eq!(
        files_mentioning(&drive, base, "seed round"),
        [format!("{base}/comments/2026-05.md"), format!("{base}/messages/Sarah Chen.md")]
    );
    let again = connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // A later export: the conversation grew and got a title, and keeps its file.
    let more = format!(
        "{LINKEDIN_MESSAGES}2-abc==,Seed round,Sarah Chen,https://www.linkedin.com/in/sarahchen,Alex Morgan,https://www.linkedin.com/in/alexmorgan,2026-05-22 09:00:00 UTC,,\"Term sheet attached.\",INBOX,,No,No\n"
    );
    let newer = linkedin_export(dir.path(), "Complete_LinkedInDataExport_05-23-2026.zip", &more);
    let report = connectors::import(&drive, "linkedin", &newer, "work", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    let sarah = read(&drive, &format!("{base}/messages/Sarah Chen.md"));
    assert!(sarah.contains("# Seed round") && sarah.contains("Term sheet attached."), "{sarah}");
}

#[test]
fn a_reddit_export_files_history_saved_posts_and_subreddits_under_the_username() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "export_alexm_20260601.zip",
        &[
            ("statistics.csv", b"statistic,value\naccount name,alexm\nexport time,2026-06-01 04:43:58 UTC\n"),
            ("account_gender.csv", b"account_gender\nopt_out\n"),
            (
                "posts.csv",
                b"id,permalink,date,ip,subreddit,gildings,title,url,body\n\
                  1tm0ihw,https://www.reddit.com/r/rust/comments/1tm0ihw/why_we_wrote_our_drive_in_rust/,2026-05-24 15:19:35 UTC,10.0.0.1,rust,0,Why we wrote our drive in Rust,https://www.reddit.com/r/rust/comments/1tm0ihw/why_we_wrote_our_drive_in_rust/,\"Memory safety, and one binary.\n\nAMA.\"\n",
            ),
            (
                "comments.csv",
                b"id,permalink,date,ip,subreddit,gildings,gildings_silver,gildings_supergold,link,parent,body,media\n\
                  ooqa28h,https://www.reddit.com/r/startups/comments/1trt6vo/comment/ooqa28h/,2026-05-30 08:57:37 UTC,10.0.0.1,startups,0,0,0,https://www.reddit.com/r/startups/comments/1trt6vo,ooq9vl7,Raise less than you think on a SAFE.,\n",
            ),
            (
                "messages_archive.csv",
                b"id,permalink,thread_id,date,ip,from,to,subject,body\n2abc,https://www.reddit.com/message/messages/2abc,,2026-05-25 12:00:00 UTC,,throwaway_vc,alexm,Your post,Happy to chat about rust tooling.\n",
            ),
            ("messages_archive_headers.csv", b"id,permalink,thread_id,date,ip,from,to\n"),
            (
                "chat_history.csv",
                b"message_id,created_at,updated_at,username,message,thread_parent_message_id,channel_url,subreddit,channel_name,conversation_type\n\
                  $abc,2026-05-26 03:20:28 UTC,2026-05-26 03:20:28 UTC,/u/alexm,See you at the meetup,,https://chat.reddit.com/room/x,,Rust Bay Area,group\n",
            ),
            ("saved_posts.csv", b"id,permalink\n1abc,https://www.reddit.com/r/rust/comments/1abc/why_is_rust_fast/\n"),
            ("saved_comments.csv", b"id,permalink\n"),
            (
                "post_votes.csv",
                b"id,permalink,direction\n1tm0ihw,https://www.reddit.com/r/rust/comments/1tm0ihw/why_we_wrote_our_drive_in_rust/,none\n1trt6vo,https://www.reddit.com/r/startups/comments/1trt6vo/how_much_should_we_raise/,up\n",
            ),
            ("subscribed_subreddits.csv", b"subreddit\nstartups\nrust\n"),
            ("ip_logs.csv", b"date,ip\n"),
        ],
    );
    let report = connectors::import(&drive, "reddit", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/reddit/alexm";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/chats/2026-05.md"),
            format!("{base}/comments/2026-05.md"),
            format!("{base}/messages/2026-05.md"),
            format!("{base}/posts/2026-05.md"),
            format!("{base}/saved.md"),
            format!("{base}/subreddits.md"),
            format!("{base}/votes.md"),
        ]
    );
    let posts = read(&drive, &format!("{base}/posts/2026-05.md"));
    assert!(
        posts.contains("[r/rust](https://www.reddit.com/r/rust/) · **[Why we wrote our drive in Rust](https://www.reddit.com/r/rust/comments/1tm0ihw/why_we_wrote_our_drive_in_rust/)**: Memory safety, and one binary. AMA."),
        "{posts}"
    );
    assert!(
        read(&drive, &format!("{base}/messages/2026-05.md")).contains("**throwaway_vc** → **alexm** · “Your post”")
    );
    assert!(
        read(&drive, &format!("{base}/chats/2026-05.md")).contains("**alexm** in Rust Bay Area: See you at the meetup")
    );
    let saved = read(&drive, &format!("{base}/saved.md"));
    assert!(
        saved.contains("[r/rust: why is rust fast](https://www.reddit.com/r/rust/comments/1abc/why_is_rust_fast/)"),
        "{saved}"
    );
    let votes = read(&drive, &format!("{base}/votes.md"));
    assert!(votes.contains("## Upvoted (1)") && !votes.contains("why we wrote"), "{votes}");

    assert_eq!(files_mentioning(&drive, base, "SAFE"), [format!("{base}/comments/2026-05.md")]);
    let again = connectors::import(&drive, "reddit", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_netflix_viewing_history_csv_reads_the_date_order_it_was_written_in() {
    let (dir, drive) = new_drive();
    // A UK account writes day/month/year.
    write(
        dir.path(),
        "NetflixViewingHistory.csv",
        "Title,Date\n\"The Diplomat: Season 2: The Cinderella Thing\",\"13/05/2026\"\n\"Squid Game: Season 3: Hide and Seek\",\"01/05/2026\"\n\"Squid Game: Season 3: Hide and Seek\",\"01/05/2026\"\n"
            .as_bytes(),
    );
    let export = dir.path().join("NetflixViewingHistory.csv");
    let report = connectors::import(&drive, "netflix", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(files_under(&drive, "/personal/netflix/me"), ["/personal/netflix/me/viewing/2026-05.md"]);
    let may = read(&drive, "/personal/netflix/me/viewing/2026-05.md");
    assert!(may.contains("entries: 2") && may.contains("## Wednesday 13 May"), "{may}");
    // Netflix only gives the day, so no time is shown.
    assert!(may.contains("## Friday 1 May\n\n- **Squid Game: Season 3: Hide and Seek**"), "{may}");

    assert_eq!(files_mentioning(&drive, "/personal/netflix", "Cinderella").len(), 1);
    let again = connectors::import(&drive, "netflix", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_netflix_account_download_files_each_profile_without_trailers() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "netflix-report.zip",
        &[
            (
                "netflix-report/ACCOUNT/AccountDetails.csv",
                b"First Name,Last Name,Email Address,Phone Number,Country Of Registration,Country Of Signup,PrimaryLang\nAlex,Morgan,alex@gmail.com,,US,US,en-US\n",
            ),
            (
                "netflix-report/CONTENT_INTERACTION/ViewingActivity.csv",
                b"Profile Name,Start Time,Duration,Attributes,Title,Supplemental Video Type,Device Type,Bookmark,Latest Bookmark,Country\n\
                  Alex,2026-05-12 20:05:12,00:52:10,,The Diplomat: Season 2: The Cinderella Thing (Episode 1),,Chrome PC (Cadmium),00:52:10,00:52:10,US (United States)\n\
                  Alex,2026-05-12 20:01:00,00:00:40,Autoplayed: user action: None; ,THE_DIPLOMAT_S2_TRAILER,TRAILER,Chrome PC (Cadmium),00:00:40,00:00:40,US (United States)\n\
                  Alex,2026-05-13 21:00:00,01:16:56,View was hidden; ,Something private,,Chrome PC (Cadmium),01:16:56,01:16:56,US (United States)\n\
                  Kids,2026-05-14 15:00:00,01:30:00,,How to Train Your Dragon,N/A,Smart TV,01:30:00,01:30:00,US (United States)\n",
            ),
        ],
    );
    connectors::import(&drive, "netflix", &export, "personal", None).unwrap();
    let base = "/personal/netflix/alex@gmail.com";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/viewing/Alex/2026-05.md"), format!("{base}/viewing/Kids/2026-05.md")]
    );
    let alex = read(&drive, &format!("{base}/viewing/Alex/2026-05.md"));
    assert!(alex.contains("entries: 1") && alex.contains("# Viewing activity (Alex) — May 2026"), "{alex}");
    assert!(alex.contains("**The Diplomat: Season 2: The Cinderella Thing (Episode 1)** (52 min)"), "{alex}");
    assert!(!alex.contains("TRAILER") && !alex.contains("Something private"), "{alex}");
    assert!(read(&drive, &format!("{base}/viewing/Kids/2026-05.md")).contains("(1 h 30 min)"));
    let again = connectors::import(&drive, "netflix", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_goodreads_library_becomes_one_document_per_shelf_and_the_reviews() {
    let (dir, drive) = new_drive();
    let csv = "Book Id,Title,Author,Author l-f,Additional Authors,ISBN,ISBN13,My Rating,Average Rating,Publisher,Binding,Number of Pages,Year Published,Original Publication Year,Date Read,Date Added,Bookshelves,Bookshelves with positions,Exclusive Shelf,My Review,Spoiler,Private Notes,Read Count,Recommended For,Recommended By,Owned Copies,Original Purchase Date,Original Purchase Location,Condition,Condition Description,BCID\n\
               34220725,Never Use Futura,Doug Thomas,\"Thomas, Doug\",Ellen Lupton,\"=\"\"1616895721\"\"\",\"=\"\"9781616895723\"\"\",4,4.29,Princeton Architectural Press,Paperback,208,2017,,2017/11/12,2017/07/09,favourites,favourites (#1),read,\"Halfway between a coffee-table book and a read-through.<br/><br/>Gorgeous typesetting.\",,Lend to Sam,1,,,0,,,,,\n\
               7805,Pale Fire,Vladimir Nabokov,\"Nabokov, Vladimir\",,\"=\"\"0141185260\"\"\",\"=\"\"9780141185262\"\"\",0,4.19,Penguin Books Ltd,Paperback,246,2000,1962,,2013/10/09,to-read,to-read (#26),to-read,,,,0,,,0,,,,,\n\
               13278990,The Housing Monster,prole.info,\"prole.info, prole.info\",,\"=\"\"160486530X\"\"\",\"=\"\"9781604865301\"\"\",0,3.77,PM Press,Paperback,160,2012,2011,,2017/12/07,currently-reading,currently-reading (#3),currently-reading,,,,1,,,0,,,,,\n";
    write(dir.path(), "goodreads_library_export.csv", csv.as_bytes());
    let export = dir.path().join("goodreads_library_export.csv");
    connectors::import(&drive, "goodreads", &export, "personal", None).unwrap();
    let base = "/personal/goodreads/me";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/reviews.md"),
            format!("{base}/shelves/currently-reading.md"),
            format!("{base}/shelves/favourites.md"),
            format!("{base}/shelves/read.md"),
            format!("{base}/shelves/to-read.md"),
        ]
    );
    let read_shelf = read(&drive, &format!("{base}/shelves/read.md"));
    assert!(
        read_shelf.contains(
            "# Read\n\n- **Never Use Futura** (2017) — Doug Thomas, Ellen Lupton · rated 4/5 · read 2017-11-12"
        ),
        "{read_shelf}"
    );
    assert!(
        read(&drive, &format!("{base}/shelves/to-read.md"))
            .contains("**Pale Fire** (1962) — Vladimir Nabokov · added 2013-10-09")
    );
    let reviews = read(&drive, &format!("{base}/reviews.md"));
    assert!(
        reviews.contains("a read-through.\n\nGorgeous typesetting.") && reviews.contains("Private notes: Lend to Sam"),
        "{reviews}"
    );

    assert_eq!(files_mentioning(&drive, base, "typesetting"), [format!("{base}/reviews.md")]);
    let again = connectors::import(&drive, "goodreads", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_letterboxd_export_files_the_diary_reviews_ratings_and_lists_under_the_username() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "letterboxd-alexm-2026-09-10-22-08-utc.zip",
        &[
            (
                "profile.csv",
                b"Date Joined,Username,Given Name,Family Name,Email Address,Location,Website,Bio,Pronoun,Favorite Films\n2026-09-06,alexm,Alex,Morgan,alex@gmail.com,,,,They / their,\n",
            ),
            (
                "watched.csv",
                b"Date,Name,Year,Letterboxd URI\n2026-09-11,Free Solo,2018,https://boxd.it/iEEq\n2026-09-11,Blade Runner 2049,2017,https://boxd.it/b8wK\n",
            ),
            (
                "ratings.csv",
                b"Date,Name,Year,Letterboxd URI,Rating\n2026-09-11,Free Solo,2018,https://boxd.it/iEEq,5\n2026-09-11,Blade Runner 2049,2017,https://boxd.it/b8wK,4.5\n",
            ),
            (
                "diary.csv",
                b"Date,Name,Year,Letterboxd URI,Rating,Rewatch,Tags,Watched Date\n2026-09-11,Free Solo,2018,https://boxd.it/ggWgth,5,Yes,climbing,2026-09-10\n",
            ),
            (
                "reviews.csv",
                b"Date,Name,Year,Letterboxd URI,Rating,Rewatch,Review,Tags,Watched Date\n2026-09-11,Free Solo,2018,https://boxd.it/ggWgth,5,Yes,\"Sweaty palms the whole way up.<br />El Cap is <i>terrifying</i>.\",climbing,2026-09-10\n",
            ),
            (
                "watchlist.csv",
                b"Date,Name,Year,Letterboxd URI\n2026-09-11,Coyote vs. Acme,2026,https://boxd.it/JHdm\n",
            ),
            ("comments.csv", b"Date,Content,Comment\n"),
            ("deleted/diary.csv", b"Date,Name,Year,Letterboxd URI,Rating,Rewatch,Tags,Watched Date\n2026-09-11,Cats,2019,https://boxd.it/zzzz,0.5,No,,2026-09-09\n"),
            ("orphaned/diary.csv", b"Date,Name,Year,Letterboxd URI,Rating,Rewatch,Tags,Watched Date\n"),
            ("likes/films.csv", b"Date,Name,Year,Letterboxd URI\n2026-09-11,Free Solo,2018,https://boxd.it/iEEq\n"),
            ("likes/reviews.csv", b"Date,Name,Year,Letterboxd URI\n"),
            (
                "lists/batmen.csv",
                b"Letterboxd list export v7\r\nDate,Name,Tags,URL,Description\r\n2026-09-22,Batmen,,https://boxd.it/LSTb2,\r\n\r\nPosition,Name,Year,URL,Description\r\n1,Batman,1989,https://boxd.it/2aIU,\r\n2,Batman,1943,https://boxd.it/47tQ,\r\n",
            ),
        ],
    );
    let report = connectors::import(&drive, "letterboxd", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/letterboxd/alexm";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/diary/2026-09.md"),
            format!("{base}/likes.md"),
            format!("{base}/lists/Batmen.md"),
            format!("{base}/ratings.md"),
            format!("{base}/reviews.md"),
            format!("{base}/watched.md"),
            format!("{base}/watchlist.md"),
        ]
    );
    let diary = read(&drive, &format!("{base}/diary/2026-09.md"));
    assert!(
        diary.contains("## Thursday 10 September\n\n- **[Free Solo](https://boxd.it/ggWgth)** (2018) · rated 5/5 · rewatch · tags: climbing"),
        "{diary}"
    );
    assert!(!diary.contains("Cats"), "deleted entries stay deleted");
    let ratings = read(&drive, &format!("{base}/ratings.md"));
    assert!(ratings.find("Free Solo").unwrap() < ratings.find("Blade Runner").unwrap(), "{ratings}");
    let reviews = read(&drive, &format!("{base}/reviews.md"));
    assert!(
        reviews.contains(
            "watched 2026-09-10 · rated 5/5 · rewatch\n\nSweaty palms the whole way up.\nEl Cap is terrifying."
        ),
        "{reviews}"
    );
    assert!(read(&drive, &format!("{base}/lists/Batmen.md")).contains("2. **[Batman](https://boxd.it/47tQ)** (1943)"));

    assert_eq!(files_mentioning(&drive, base, "El Cap"), [format!("{base}/reviews.md")]);
    let again = connectors::import(&drive, "letterboxd", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn kindle_clippings_become_one_document_per_book_without_repeats() {
    let (dir, drive) = new_drive();
    let entries = [
        "The Hobbit (J.R.R. Tolkien)\r\n- Your Highlight on page 1 | Location 100-101 | Added on Tuesday, May 12, 2026 9:14:00 AM\r\n\r\nIn a hole in the ground\r\n",
        "The Hobbit (J.R.R. Tolkien)\r\n- Your Highlight on page 1 | Location 100-103 | Added on Tuesday, May 12, 2026 9:15:00 AM\r\n\r\nIn a hole in the ground there lived a hobbit.\r\n",
        "The Hobbit (J.R.R. Tolkien)\r\n- Your Note on page 1 | Location 103 | Added on Tuesday, May 12, 2026 9:16:00 AM\r\n\r\nThe most famous opening line.\r\n",
        "The Hobbit (J.R.R. Tolkien)\r\n- Your Bookmark on page 30 | Location 400 | Added on Wednesday, May 13, 2026 10:00:00 PM\r\n\r\n\r\n",
        "Der Process (Franz Kafka)\r\n- Ihre Markierung auf Seite 7 | Position 88-90 | Hinzugefügt am Donnerstag, 14. Mai 2026 08:00:00\r\n\r\nJemand musste Josef K. verleumdet haben.\r\n",
    ];
    let clippings: String = entries.iter().map(|e| format!("\u{feff}{e}==========\r\n")).collect();
    write(dir.path(), "documents/My Clippings.txt", clippings.as_bytes());
    let export = dir.path().join("documents/My Clippings.txt");
    let report = connectors::import(&drive, "kindle", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/kindle/me";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/Der Process — Franz Kafka.md"), format!("{base}/The Hobbit — J.R.R. Tolkien.md")]
    );
    let hobbit = read(&drive, &format!("{base}/The Hobbit — J.R.R. Tolkien.md"));
    assert!(hobbit.contains("highlights: 1") && hobbit.contains("notes: 1"), "{hobbit}");
    assert!(hobbit.contains("# The Hobbit — J.R.R. Tolkien\n\n> In a hole in the ground there lived a hobbit.\n\n_page 1 · location 100–103 · added 2026-05-12 09:15_"), "{hobbit}");
    assert_eq!(hobbit.matches("In a hole in the ground").count(), 1, "the shorter first try is dropped: {hobbit}");
    assert!(
        hobbit.contains("**Note:** The most famous opening line.")
            && hobbit.contains("## Bookmarks\n\n- page 30 · location 400 · added 2026-05-13 22:00"),
        "{hobbit}"
    );
    assert!(read(&drive, &format!("{base}/Der Process — Franz Kafka.md")).contains("added 2026-05-14 08:00"));

    assert_eq!(files_mentioning(&drive, base, "lived a hobbit").len(), 1);
    let again = connectors::import(&drive, "kindle", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // The Kindle's file was emptied since: a new highlight is added and the old ones stay.
    let fresh = "\u{feff}The Hobbit (J.R.R. Tolkien)\r\n- Your Highlight on page 5 | Location 160-161 | Added on Friday, May 15, 2026 7:00:00 AM\r\n\r\nIt had a perfectly round door like a porthole.\r\n==========\r\n";
    write(dir.path(), "later/My Clippings.txt", fresh.as_bytes());
    let report =
        connectors::import(&drive, "kindle", &dir.path().join("later/My Clippings.txt"), "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    let hobbit = read(&drive, &format!("{base}/The Hobbit — J.R.R. Tolkien.md"));
    assert!(
        hobbit.contains("lived a hobbit") && hobbit.contains("porthole") && hobbit.contains("highlights: 2"),
        "{hobbit}"
    );
}

const CHROME_BOOKMARKS: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file.
     It will be read and overwritten.
     DO NOT EDIT! -->
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1700000000" LAST_MODIFIED="1778580000" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
    <DL><p>
        <DT><A HREF="https://paulgraham.com/articles.html" ADD_DATE="1778580000" ICON="data:image/png;base64,AAAA">Essays by Paul Graham</A>
        <DT><H3 ADD_DATE="1700000000" LAST_MODIFIED="1778580000">Fundraising</H3>
        <DL><p>
            <DT><A HREF="https://www.ycombinator.com/documents" ADD_DATE="1778580000">YC Documents &amp; SAFE</A>
        </DL><p>
    </DL><p>
    <DT><H3 ADD_DATE="1700000000" LAST_MODIFIED="1778580000">Other bookmarks</H3>
    <DL><p>
        <DT><A HREF="https://doc.rust-lang.org/book/" ADD_DATE="1778580000">The Rust Programming Language</A>
    </DL><p>
</DL><p>
"#;

#[test]
fn a_bookmarks_file_becomes_one_document_per_top_folder() {
    let (dir, drive) = new_drive();
    write(dir.path(), "bookmarks_5_12_26.html", CHROME_BOOKMARKS.as_bytes());
    let export = dir.path().join("bookmarks_5_12_26.html");
    let report = connectors::import(&drive, "bookmarks", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/bookmarks/me";
    assert_eq!(files_under(&drive, base), [format!("{base}/Bookmarks bar.md"), format!("{base}/Other bookmarks.md")]);
    let bar = read(&drive, &format!("{base}/Bookmarks bar.md"));
    assert!(
        bar.contains("bookmarks: 2")
            && bar.contains("- [Essays by Paul Graham](https://paulgraham.com/articles.html) · added "),
        "{bar}"
    );
    assert!(bar.contains("## Fundraising\n\n- [YC Documents & SAFE](https://www.ycombinator.com/documents)"), "{bar}");

    assert_eq!(files_mentioning(&drive, base, "Paul Graham"), [format!("{base}/Bookmarks bar.md")]);
    let again = connectors::import(&drive, "bookmarks", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn bookmarks_are_found_in_a_takeout_by_what_they_are() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260512.zip",
        &[
            ("Takeout/Chrome/Bookmarks.html", CHROME_BOOKMARKS.as_bytes()),
            ("Takeout/archive_browser.html", b"<html><body>Your Takeout</body></html>"),
        ],
    );
    connectors::import(&drive, "bookmarks", &export, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!(files_under(&drive, "/personal/bookmarks/alex@gmail.com").len(), 2);
}

#[test]
fn each_connector_says_when_it_was_given_the_wrong_export() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "something.zip", &[("notes.txt", b"hello"), ("page.html", b"<html>hi</html>")]);
    for (id, name) in [
        ("linkedin", "LinkedIn export"),
        ("reddit", "Reddit export"),
        ("netflix", "Netflix export"),
        ("goodreads", "Goodreads export"),
        ("letterboxd", "Letterboxd export"),
        ("kindle", "Kindle clippings"),
        ("bookmarks", "bookmarks export"),
    ] {
        let err = connectors::import(&drive, id, &export, "personal", None).unwrap_err();
        assert!(
            err.to_string().contains(&format!("doesn't look like a {name}"))
                || err.to_string().contains(&format!("doesn't look like {name}")),
            "{id}: {err}"
        );
    }
    assert!(files_under(&drive, "/personal").is_empty());
}

#[test]
fn netflix_profiles_named_alike_or_like_a_month_each_keep_their_own_history() {
    let (dir, drive) = new_drive();
    let rows = "Profile Name,Start Time,Duration,Attributes,Title,Supplemental Video Type,Device Type,Bookmark,Latest Bookmark,Country\n\
        Kids,2026-05-12 18:00:00,00:30:00,,Bluey: Season 1: Magic Xylophone,,TV,00:07:00,00:07:00,US\n\
        kids,2026-05-13 18:00:00,00:30:00,,Paw Patrol: Pups Save a Bus,,TV,00:22:00,00:22:00,US\n\
        2026-05.md,2026-05-14 18:00:00,00:30:00,,Dark: Secrets,,TV,00:45:00,00:45:00,US\n";
    let export = zip(dir.path(), "netflix-report.zip", &[("CONTENT_INTERACTION/ViewingActivity.csv", rows.as_bytes())]);
    let report = connectors::import(&drive, "netflix", &export, "personal", Some("alex@gmail.com")).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let files = files_under(&drive, "/personal/netflix/alex@gmail.com/viewing");
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().any(|f| f.contains("/Profile 2026-05.md/")), "{files:?}");
    let again = connectors::import(&drive, "netflix", &export, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

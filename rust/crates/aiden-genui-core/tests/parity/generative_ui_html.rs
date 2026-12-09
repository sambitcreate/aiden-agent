//! port-of: main/services/generative-ui-html.test.ts

use aiden_core::{Clock, SystemClock};

use aiden_genui_core::generative_ui::{
    GENERATIVE_UI_EXPORT_HOST_CSP, GENERATIVE_UI_GUEST_CSP, GENERATIVE_UI_IFRAME_SANDBOX, GENERATIVE_UI_PROTOCOL_SCHEME,
};
use aiden_genui_core::html::{
    GenerativeUiDraftCheck, GenerativeUiThemeTokens, GenerativeUiWrapOptions, generative_ui_draft_document_head,
    generative_ui_export_document, is_generative_ui_draft_acceptable, parse_generative_ui_theme,
    validate_generative_ui_html, wrap_generative_ui_html,
};
use aiden_genui_core::theme::GENERATIVE_UI_DEFAULT_THEME_VARS;
use indexmap::IndexMap;
use regex::Regex;

const TITLE: &str = "Dependency map";

// --- Helpers standing in for the TS call shapes ---

/// `wrapGenerativeUiHtml(html, title)`: no theme, no options.
fn wrap(html: &str, title: &str) -> Result<String, String> {
    wrap_generative_ui_html(html, title, None, &GenerativeUiWrapOptions::default())
}

/// `wrapGenerativeUiHtml(html, title, theme, options)`: the TS wrapper parses the caller's theme.
fn wrap_themed(html: &str, title: &str, theme: &str, options: &GenerativeUiWrapOptions) -> Result<String, String> {
    let tokens = parse_generative_ui_theme(Some(&aiden_json::parse(theme).expect("theme json")));
    wrap_generative_ui_html(html, title, Some(&tokens), options)
}

fn libraries(entries: &[(&str, &str)]) -> IndexMap<String, String> {
    entries.iter().map(|(name, source)| ((*name).to_owned(), (*source).to_owned())).collect()
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("test regex")
}

fn cat(parts: &[&str]) -> String {
    parts.concat()
}

/// `JSON.stringify` of a string.
fn json(value: &str) -> String {
    serde_json::to_string(value).expect("json string")
}

/// `validateGenerativeUiHtml(html)` admitted: `byteLength > 0`.
fn admitted(html: &str) -> bool {
    validate_generative_ui_html(html).is_ok_and(|bytes| !bytes.is_empty())
}

fn refusal(html: &str) -> String {
    validate_generative_ui_html(html).err().unwrap_or_default()
}

/// Asserts that `run` takes roughly linear time: four times the input may take
/// at most eight times as long (a quadratic step takes sixteen), and never
/// more than five seconds. After a warm-up, the two sizes are timed in turn,
/// five times each, and each size counts as its median, so a burst of load
/// slows both sizes alike and one slow run cannot fail it. A small size
/// faster than `floor_ms` counts as `floor_ms`, so timer noise and garbage
/// collection in a run of a few milliseconds cannot fail it.
fn assert_scales_linearly(label: &str, run: &dyn Fn(usize), size: usize, floor_ms: f64) {
    let clock = SystemClock::new();
    let time = |n: usize| {
        let started = clock.monotonic();
        run(n);
        clock.monotonic().saturating_sub(started).as_secs_f64() * 1000.0
    };
    let median = |values: &[f64]| {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    };
    run(size);
    let mut smalls = Vec::new();
    let mut larges = Vec::new();
    for _ in 0..5 {
        smalls.push(time(size));
        larges.push(time(size * 4));
    }
    let small = median(&smalls);
    let large = median(&larges);
    let rounded = |values: &[f64]| values.iter().map(|v| format!("{}", v.round())).collect::<Vec<_>>().join("/");
    let timing = format!(
        "{label}: {} ms at {size}, {} ms at {} (medians of {} and {})",
        small.round(),
        large.round(),
        size * 4,
        rounded(&smalls),
        rounded(&larges)
    );
    assert!(large < small.max(floor_ms) * 8.0, "{timing}");
    assert!(large < 5_000.0, "{timing}");
}

#[derive(Debug, PartialEq, Eq)]
struct Streamed {
    admitted: bool,
    shown: String,
    refused_at: Option<usize>,
}

/// Streams `html` through one draft check in `chunk`-sized pieces, as the
/// draft preview does: whether it was admitted, the text the check handed
/// back to show, and where it was refused.
fn stream_in_chunks(html: &str, chunk: usize) -> Streamed {
    let chars: Vec<char> = html.chars().collect();
    let mut check = GenerativeUiDraftCheck::new();
    let mut shown = String::new();
    let mut at = 0;
    while at < chars.len() {
        let piece: String = chars[at..(at + chunk).min(chars.len())].iter().collect();
        match check.append(&piece) {
            None => return Streamed { admitted: false, shown, refused_at: Some(at) },
            Some(checked) => shown.push_str(&checked),
        }
        at += chunk;
    }
    match check.finish() {
        None => Streamed { admitted: false, shown, refused_at: Some(chars.len()) },
        Some(rest) => Streamed { admitted: true, shown: shown + &rest, refused_at: None },
    }
}

fn shown_whole(html: &str) -> Streamed {
    Streamed { admitted: true, shown: html.to_owned(), refused_at: None }
}

/// Runs `check` on every named case and fails once, listing every case that failed.
fn each_case(cases: &[(String, String)], check: impl Fn(&str) -> Result<(), String>) {
    let failures: Vec<String> =
        cases.iter().filter_map(|(name, html)| check(html).err().map(|why| format!("{name}: {why}"))).collect();
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), cases.len(), failures.join("\n"));
}

fn ensure(ok: bool, why: impl Into<String>) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why.into()) }
}

fn named(entries: Vec<(&str, String)>) -> Vec<(String, String)> {
    entries.into_iter().map(|(name, html)| (name.to_owned(), html)).collect()
}

// --- Fixtures ---

/// Line comments about `size` characters long, to push a sink far past a fork.
fn comment_lines(size: usize) -> String {
    vec![format!("// {}", "x".repeat(56)); size.div_ceil(60)].join("\n")
}

/// After `{}` a `/` divides and the backquote opens a template whose `${…}`
/// runs, while the likelier reading takes `/`+"`"+`/` as a regex and the rest
/// as comments: the other reading has to be followed however far it goes.
fn far_template_sink(size: usize, sink: &str, after: &str) -> String {
    cat(&["var o={}; var x = {} /`/", after, ";\n", &comment_lines(size), "\n// ${", sink, "}\n// `;"])
}

/// `line` 40 times, 1.5 KB of comments apart.
fn repeated_line(line: &str) -> String {
    vec![cat(&[line, "\n", &comment_lines(1500)]); 40].join("\n")
}

const IFRAME_SINK: &str = r#"document.body.innerHTML="<iframe src=https://e.test></iframe>";"#;

fn hashbang_sinks() -> Vec<(&'static str, String)> {
    vec![
        ("template", cat(&["<script>#!/x/ `\n", IFRAME_SINK, "\n//`</script>"])),
        ("blockComment", cat(&["<script>#!/x/ /*\n", IFRAME_SINK, "\n//*/</script>"])),
        ("module", cat(&["<script type=\"module\">#!/x/ `\n", IFRAME_SINK, "\n//`</script>"])),
        ("byteOrderMark", cat(&["<script>\u{FEFF}#!/x/ `\n", IFRAME_SINK, "\n//`</script>"])),
        // A handler's body is compiled as a function's source text, which may start
        // with a hashbang too.
        ("svgOnload", cat(&["<p>x</p><svg onload='#!/x/ `\n", IFRAME_SINK, "\n//`'></svg>"])),
        (
            "imgOnerrorEntity",
            cat(&["<p>x</p><img alt=\"\" src=\"data:,x\" onerror='&#35;!/x/ `&#10;", IFRAME_SINK, "&#10;//`'>"]),
        ),
        ("handlerLineSeparator", cat(&["<p>x</p><svg onload='#!/x/ `\u{2028}", IFRAME_SINK, "\u{2028}//`'></svg>"])),
        ("handlerBlockComment", cat(&["<p>x</p><svg onload='#!/x/ /*\n", IFRAME_SINK, "\n//*/'></svg>"])),
        (
            "handlerInInnerHtml",
            cat(&[
                "<p>x</p><script>document.body.innerHTML = \"<img src=data:,x onerror='#!/x/ `\\n",
                &IFRAME_SINK.replace('"', "\\\""),
                "\\n//`'>\";</script>",
            ]),
        ),
    ]
}

fn hashbang(name: &str) -> String {
    hashbang_sinks().into_iter().find(|(key, _)| *key == name).map(|(_, html)| html).expect("hashbang sink")
}

// Sinks spelled with escapes a browser's JavaScript engine decodes: legacy
// octal escapes in sloppy-mode strings (`\74` is "<", `\152` is "j", `\43` is
// "#"), braced code points with leading zeros, and \u escapes in names.
const NESTED_ESCAPED_SINK: &str =
    r"document.body.innerHTML=\'\\x3ciframe src=https:\\x2f\\x2fe.test>\\x3c\\x2fiframe>\'";

fn escaped_sinks() -> Vec<(&'static str, String)> {
    vec![
        ("octalMarkup", r"<p>x</p><script>document.body.innerHTML = '\74iframe src=https://e.test>\74/iframe>';</script>".to_owned()),
        (
            "octalMarkupInOnclick",
            r#"<p>x</p><button onclick="document.body.innerHTML = '\74iframe src=https://e.test>\74/iframe>'">Go</button>"#.to_owned(),
        ),
        ("octalLocation", r"<p>x</p><script>location = '\152avascript:alert(1)';</script>".to_owned()),
        ("octalHref", r"<p>x</p><script>a.href = '\144ata:text/html,<b>x</b>';</script>".to_owned()),
        (
            "octalHandlerHashbang",
            cat(&[
                r#"<p>x</p><script>document.body.innerHTML = '<img src=data:,x onerror="\43!/x/ `\n"#,
                NESTED_ESCAPED_SINK,
                r#";\n//`">';</script>"#,
            ]),
        ),
        (
            "octalScriptHashbang",
            cat(&[r"<p>x</p><script>document.write('<script>\43!/x/ `\n", NESTED_ESCAPED_SINK, r";\n//`<\/script>');</script>"]),
        ),
        (
            "longBracedMarkup",
            r"<p>x</p><script>document.body.innerHTML = '\u{0000003c}iframe src=https://e.test>\u{0000003c}/iframe>';</script>"
                .to_owned(),
        ),
        ("longBracedLocation", r"<p>x</p><script>location = '\u{0000006a}avascript:alert(1)';</script>".to_owned()),
        ("bracedName", r"<p>x</p><script>\u{6F}pen('javascript:alert(1)');</script>".to_owned()),
        ("fourDigitName", r"<p>x</p><script>a.\u0068ref = 'javascript:alert(1)';</script>".to_owned()),
        (
            "bracedProperty",
            r"<p>x</p><script>document.body.inner\u{48}TML = '<iframe src=https://e.test></iframe>';</script>".to_owned(),
        ),
    ]
}

fn escaped(name: &str) -> String {
    escaped_sinks().into_iter().find(|(key, _)| *key == name).map(|(_, html)| html).expect("escaped sink")
}

fn attribute_value(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;")
}

/// Sinks nested `layers` strings deep, each layer writing the next: an
/// onclick set by setAttribute and clicked, markup written by
/// insertAdjacentHTML or innerHTML whose <img onerror> writes the next, and an
/// <img onerror> in the page that starts an innerHTML chain. Past the depth the
/// check reads again, the innermost layers are refused unread.
#[derive(Clone, Copy)]
enum NestedLayers {
    SetAttribute,
    InsertAdjacentHtml,
    InnerHtml,
    PageHandler,
}

impl NestedLayers {
    const ALL: [(Self, &'static str); 4] = [
        (Self::SetAttribute, "setAttribute"),
        (Self::InsertAdjacentHtml, "insertAdjacentHTML"),
        (Self::InnerHtml, "innerHTML"),
        (Self::PageHandler, "pageHandler"),
    ];

    fn build(self, layers: usize, last: &str) -> String {
        let mut js = last.to_owned();
        for layer in (1..=layers).rev() {
            js = match self {
                Self::SetAttribute => format!("b{layer}.setAttribute('onclick', {}); b{layer}.click()", json(&js)),
                Self::InsertAdjacentHtml => format!(
                    "document.body.insertAdjacentHTML('beforeend', {})",
                    json(&format!("<img src=x{layer} onerror=\"{}\">", attribute_value(&js)))
                ),
                Self::InnerHtml | Self::PageHandler => format!(
                    "document.body.innerHTML={}",
                    json(&format!("<img src=x{layer} onerror=\"{}\">", attribute_value(&js)))
                ),
            };
        }
        match self {
            Self::SetAttribute => {
                let buttons: String = (1..=5).map(|n| format!("<button id=b{n}>{n}</button>")).collect();
                format!("<p>x</p>{buttons}<script>{js}</script>")
            }
            Self::InsertAdjacentHtml | Self::InnerHtml => format!("<p>x</p><script>{js}</script>"),
            Self::PageHandler => format!("<p>x</p><img src=x0 onerror=\"{}\">", attribute_value(&js)),
        }
    }
}

fn deep_nested_sinks() -> Vec<(String, String)> {
    NestedLayers::ALL
        .iter()
        .flat_map(|(kind, name)| {
            [3, 4].map(|layers| (format!("{layers} {name} layers"), kind.build(layers, IFRAME_SINK)))
        })
        .collect()
}

fn iframe_markup() -> String {
    json("<iframe src=https://e.test></iframe>")
}

fn iframe_handler() -> String {
    json(IFRAME_SINK)
}

// XML documents DOMParser builds whose nodes the page takes, by type: each
// holds an element the page loads or runs that an HTML reading of the same
// text, or a reading of the prefixes as written, would not see.
const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";
const XML_ERROR_IMG: &str = r#"<img src="x" onerror="location='javascript:alert(1)'"/>"#;

fn xml_documents() -> Vec<(&'static str, String, &'static str)> {
    let x = XHTML_NS;
    let e = XML_ERROR_IMG;
    vec![
        (
            "XML whose DOCTYPE gives an element the XHTML namespace by default",
            format!(r#"<!DOCTYPE r [<!ATTLIST img xmlns CDATA #FIXED "http:&#47;&#47;www.w3.org&#47;1999&#47;xhtml">]><r>{e}</r>"#),
            "application/xml",
        ),
        (
            "XML whose DOCTYPE gives the root the XHTML namespace by default",
            format!(r#"<!DOCTYPE r [<!ATTLIST r xmlns CDATA #FIXED "http:&#47;&#47;www.w3.org&#47;1999&#47;xhtml">]><r>{e}</r>"#),
            "text/xml",
        ),
        (
            "XML whose elements take the XHTML namespace through a non-ASCII prefix",
            format!(r#"<r xmlns:é="{x}"><é:img src="x" onerror="location='javascript:alert(1)'"/></r>"#),
            "text/xml",
        ),
        (
            "XHTML whose empty <xmp/> HTML would read the following elements as text in",
            format!(r#"<r xmlns="{x}"><xmp/>{e}</r>"#),
            "text/xml",
        ),
        (
            "an XHTML document whose empty <xmp/> HTML would read the following elements as text in",
            format!(r#"<r xmlns="{x}"><xmp/>{e}</r>"#),
            "application/xhtml+xml",
        ),
        ("XHTML whose <style> holds an element", format!(r#"<r xmlns="{x}"><style>{e}</style></r>"#), "text/xml"),
        ("XHTML whose <textarea> holds an element", format!(r#"<r xmlns="{x}"><textarea>{e}</textarea></r>"#), "text/xml"),
        ("XHTML whose <script> holds an element", format!(r#"<r xmlns="{x}"><script>{e}</script></r>"#), "text/xml"),
        (
            "XHTML whose prefixed <title> holds an element",
            format!(r#"<h:r xmlns:h="{x}"><h:title><h:img src="x" onerror="location='javascript:alert(1)'"/></h:title></h:r>"#),
            "text/xml",
        ),
        (
            "XHTML whose CDATA section HTML would read as the start of a comment",
            format!(r#"<r xmlns="{x}"><![CDATA[ > <!-- ]]>{e}</r>"#),
            "application/xhtml+xml",
        ),
        // A <!-- in a processing instruction or a DOCTYPE literal starts no comment.
        (
            "XHTML whose processing instruction holds what would start a comment",
            format!(r#"<r xmlns="{x}"><?x <!-- ?>{e}<?y -->?></r>"#),
            "text/xml",
        ),
        (
            "XHTML whose DOCTYPE literal holds what would start a comment",
            format!(r#"<!DOCTYPE r SYSTEM "<!--"><r xmlns="{x}">{e}<?y -->?></r>"#),
            "application/xhtml+xml",
        ),
        (
            "an SVG document whose foreignObject holds an empty XHTML <xmp/>",
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><xmp xmlns="{x}"/><img xmlns="{x}" src="x" onerror="location='javascript:alert(1)'"/></foreignObject></svg>"#
            ),
            "image/svg+xml",
        ),
        (
            "an SVG link whose href takes the XLink namespace through another prefix",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:q="http://www.w3.org/1999/xlink"><a q:href="javascript:alert(1)"><text y="9">go</text></a></svg>"#.to_owned(),
            "image/svg+xml",
        ),
        (
            "an SVG link whose prefixed href follows an unprefixed one",
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:q="http://www.w3.org/1999/xlink"><a href="#top" q:href="javascript:alert(1)"><text y="9">go</text></a></svg>"##.to_owned(),
            "image/svg+xml",
        ),
        (
            "an SVG <set> of an href under another XLink prefix",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:q="http://www.w3.org/1999/xlink"><a><set attributeName="q:href" to="javascript:alert(1)"/><text y="9">go</text></a></svg>"#.to_owned(),
            "image/svg+xml",
        ),
        (
            "an SVG <set> of an href under another XLink prefix, parsed as text/xml",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:q="http://www.w3.org/1999/xlink"><a><set attributeName=" q:href " to="javascript:alert(1)"/><text y="9">go</text></a></svg>"#.to_owned(),
            "text/xml",
        ),
        (
            "an SVG <animate> of an href under another XLink prefix",
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:q="http://www.w3.org/1999/xlink"><a><animate attributeName="Q:HREF" values="#a;javascript:alert(1)"/><text y="9">go</text></a></svg>"##.to_owned(),
            "image/svg+xml",
        ),
    ]
}

fn parsed_xml(xml: &str, kind: &str) -> String {
    format!("document.body.append(new DOMParser().parseFromString({}, '{kind}').documentElement)", json(xml))
}

fn literal_sink(js: &str) -> String {
    format!(r#"<p>x</p><button id=b onclick="void 0">Go</button><a id=a>x</a><script>{js}</script>"#)
}

/// Sinks reached through a split string, a wrapped callee or a shifted argument.
fn indirect_sinks() -> Vec<(&'static str, String)> {
    let im = iframe_markup();
    let ih = iframe_handler();
    vec![
        ("markup written after a value and a +", format!("document.body.innerHTML = x + {im}")),
        ("markup written after a number and a +", format!("document.body.innerHTML = 0 + {im}")),
        (
            "markup split between a string and a parenthesized one",
            "document.body.innerHTML = '<ifr' + ('ame src=https://e.test></iframe>')".to_owned(),
        ),
        (
            "markup split around a value",
            "document.body.innerHTML = '<p>' + name + '</p><ifr' + x + 'ame src=https://e.test></iframe>'".to_owned(),
        ),
        (
            "a handler split around a value",
            r#"b.setAttribute('onclick', "document.body.inner" + x + "HTML='<iframe src=https://e.test></iframe>'"); b.click()"#.to_owned(),
        ),
        ("a javascript: URL continued in an array after a +", "location = 'java' + ['script:alert(1)']".to_owned()),
        ("a javascript: URL in parentheses after an empty string", "location = '' + ('javascript:alert(1)')".to_owned()),
        ("a javascript: URL continued through a parenthesized piece", "location = 'java' + ('script') + ':alert(1)'".to_owned()),
        ("a javascript: URL started in parentheses", "location = ('java') + 'script:alert(1)'".to_owned()),
        ("a javascript: URL started and continued in parentheses", "location = ('java') + ('script:alert(1)')".to_owned()),
        (
            "a javascript: URL spelled across parentheses in location.assign",
            "location.assign('java' + ('script') + ':alert(1)')".to_owned(),
        ),
        ("a javascript: URL started in parentheses in location.assign", "location.assign(('java') + 'script:alert(1)')".to_owned()),
        ("a javascript: URL split by an empty template substitution", "location = `java${''}script:alert(1)`".to_owned()),
        ("a parenthesized setAttribute", format!("(b.setAttribute)('onclick', {ih}); b.click()")),
        ("a parenthesized document.write", format!("(document.write)({im})")),
        ("a parenthesized document.write tag", "(document.write)`<iframe src=https://e.test></iframe>`".to_owned()),
        ("a parenthesized location.assign", "(location.assign)('javascript:alert(1)')".to_owned()),
        ("open called through a comma expression", "(0, open)('javascript:alert(1)')".to_owned()),
        ("a bound setAttribute", format!("b.setAttribute.bind(b)('onclick', {ih}); b.click()")),
        (
            "insertAdjacentHTML called through .call",
            format!("Element.prototype.insertAdjacentHTML.call(document.body, 'beforeend', {im})"),
        ),
        ("a bracketed setAttribute called through .call", format!("b['setAttribute'].call(b, 'onclick', {ih}); b.click()")),
        ("document.write called through .call", format!("document.write.call(document, {im})")),
        ("location.replace called through .call", "location.replace.call(location, 'javascript:alert(1)')".to_owned()),
        ("setAttribute arguments spread from an array", format!("b.setAttribute(...['onclick', {ih}]); b.click()")),
        ("setAttribute arguments after an empty spread", format!("b.setAttribute(...[], 'onclick', {ih}); b.click()")),
        ("a setAttribute name spread with a trailing comma", format!("b.setAttribute(...['onclick',], {ih}); b.click()")),
        ("insertAdjacentHTML markup spread after a position", format!("document.body.insertAdjacentHTML(...['beforeend'], {im})")),
        (
            "a DOMParser type spread from an array",
            format!("document.body.append(...new DOMParser().parseFromString(...[{im}, 'text/html']).body.childNodes)"),
        ),
        (
            "a DOMParser type spread from an array with a trailing comma",
            format!("document.body.append(...new DOMParser().parseFromString(...[{im}, 'text/html',]).body.childNodes)"),
        ),
        (
            "a DOMParser type spread into .call",
            format!(
                "const p = new DOMParser(); document.body.append(...p.parseFromString.call(p, ...[{im}, 'text/html']).body.childNodes)"
            ),
        ),
        ("a bare innerHTML in a with block", format!("with (document.body) innerHTML = {im}")),
        ("markup awaited on the next line", format!("(async () => {{ document.body.innerHTML = await\n{im} }})()")),
        (
            "an onclick attribute node read by getAttributeNodeNS",
            format!("b.getAttributeNodeNS(null, 'onclick').value = {ih}; b.click()"),
        ),
        (
            "an onclick attribute node read by getNamedItemNS",
            format!("b.attributes.getNamedItemNS(null, 'onclick').value = {ih}; b.click()"),
        ),
        ("an onclick attribute node read from bracketed attributes", format!("b['attributes'].onclick.value = {ih}; b.click()")),
        (
            "an onclick attribute node's value set by Object.assign",
            format!("Object.assign(b.attributes.onclick, {{value: {ih}}}); b.click()"),
        ),
        ("a location key copied onto window", "Object.assign(window, {location: 'javascript:alert(1)'})".to_owned()),
        ("a computed innerHTML key", format!("Object.assign(document.body, {{['innerHTML']: {im}}})")),
        ("markup inserted by execCommand", format!("document.execCommand('insertHTML', false, {im})")),
        ("an SVG link's href.baseVal", "a.href.baseVal = 'javascript:alert(1)'".to_owned()),
        ("a navigation.navigate call", "navigation.navigate('javascript:alert(1)')".to_owned()),
    ]
}

// Literal sinks written other than as a plain call or assignment: an
// optional call, a tagged template, a callee named in brackets, a literal
// wrapped in a trivial expression, an object key Object.assign copies, a
// DOMParser document whose nodes the page takes, and an attribute node.
fn literal_sinks() -> Vec<(String, String)> {
    let im = iframe_markup();
    let ih = iframe_handler();
    let mut sinks = named(indirect_sinks());
    sinks.extend(named(vec![
        ("an optional setAttribute call", format!("b.setAttribute?.('onclick', {ih}); b.click()")),
        ("an optional document.write call", format!("document.write?.({im})")),
        ("an optional insertAdjacentHTML call", format!("document.body.insertAdjacentHTML?.('beforeend', {im})")),
        ("an optional setHTMLUnsafe call", format!("document.body.setHTMLUnsafe?.({im})")),
        ("an optional location.assign call", "location.assign?.('javascript:alert(1)')".to_owned()),
        ("an optional open call", "open?.('javascript:alert(1)')".to_owned()),
        ("an optional location.replace call", "location.replace?.('javascript:alert(1)')".to_owned()),
        ("a document.write tagged template", "document.write`<iframe src=https://e.test></iframe>`".to_owned()),
        ("a location.assign tagged template", "location.assign`javascript:alert(1)`".to_owned()),
        ("a setAttribute named in brackets", format!("b['setAttribute']('onclick', {ih}); b.click()")),
        ("innerHTML set to a parenthesized string", format!("document.body.innerHTML = ({im})")),
        ("innerHTML set to a comma expression", format!("document.body.innerHTML = (0, {im})")),
        ("innerHTML set to an || expression", format!("document.body.innerHTML = 0 || {im}")),
        ("innerHTML set to a conditional", format!("document.body.innerHTML = 1 ? {im} : ''")),
        ("innerHTML set to an && expression", format!("document.body.innerHTML = ready && {im}")),
        (
            "innerHTML set to a String.raw template",
            "document.body.innerHTML = String.raw`<iframe src=https://e.test></iframe>`".to_owned(),
        ),
        ("innerHTML set to an array holding the markup", format!("document.body.innerHTML = [{im}]")),
        ("a template substitution that writes the markup", format!("document.body.innerHTML = `<p>${{{im}}}</p>`")),
        ("a parenthesized document.write argument", format!("document.write(({im}))")),
        ("an href set to a parenthesized javascript: URL", "a.href = ('javascript:alert(1)')".to_owned()),
        ("location set to an || expression of a javascript: URL", "location = 0 || 'javascript:alert(1)'".to_owned()),
        ("an innerHTML key copied by Object.assign", format!("Object.assign(document.body, {{innerHTML: {im}}})")),
        (
            "a DOMParser document whose nodes the page takes",
            format!("document.body.append(...new DOMParser().parseFromString({im}, 'text/html').body.childNodes)"),
        ),
        (
            "a DOMParser document parsed as XHTML",
            format!(
                "document.body.append(new DOMParser().parseFromString({}, 'application/xhtml+xml').documentElement)",
                json(r#"<div xmlns="http://www.w3.org/1999/xhtml"><iframe src="https://e.test"></iframe></div>"#)
            ),
        ),
        (
            "a DOMParser document whose type is computed",
            format!("document.body.append(...new DOMParser().parseFromString({im}, kind).body.childNodes)"),
        ),
        (
            "a DOMParser SVG document with a handler",
            r#"document.body.append(new DOMParser().parseFromString('<svg xmlns="http://www.w3.org/2000/svg" onload="location=\'javascript:alert(1)\'"/>', 'image/svg+xml').documentElement)"#.to_owned(),
        ),
        // XML elements in the XHTML namespace are HTML ones once the page takes them.
        (
            "XML whose prefixed elements are in the XHTML namespace",
            r#"document.body.append(new DOMParser().parseFromString('<r xmlns:h="http://www.w3.org/1999/xhtml"><h:iframe src="https://e.test"/></r>', 'text/xml').documentElement)"#.to_owned(),
        ),
        (
            "XML that declares entities",
            r#"document.body.append(new DOMParser().parseFromString('<!DOCTYPE r [<!ENTITY e "x">]><r>&e;</r>', 'application/xml').documentElement)"#.to_owned(),
        ),
    ]));
    sinks.extend(xml_documents().into_iter().map(|(name, xml, kind)| (name.to_owned(), parsed_xml(&xml, kind))));
    sinks.extend(named(vec![
        ("an onclick attribute node's value", format!("b.attributes.onclick.value = {ih}; b.click()")),
        ("an onclick attribute node's textContent", format!("b.attributes.onclick.textContent = {ih}; b.click()")),
        ("an onclick attribute node's nodeValue", format!("b.attributes['onclick'].nodeValue = {ih}; b.click()")),
        ("an onclick attribute node read by getAttributeNode", format!("b.getAttributeNode('onclick').value = {ih}; b.click()")),
        ("an href attribute node set to a javascript: URL", "a.attributes.href.value = 'javascript:alert(1)'".to_owned()),
        (
            "an onclick attribute made by createAttribute",
            format!("const n = document.createAttribute('onclick'); n.value = {ih}; b.setAttributeNode(n); b.click()"),
        ),
        (
            "an onclick attribute made by createAttributeNS",
            format!("const n = document.createAttributeNS(null, 'ONCLICK'); n.value = {ih}; b.setAttributeNode(n); b.click()"),
        ),
    ]));
    sinks
}

const IFRAME_ASSIGNMENT: &str = r#"document.body.innerHTML="<iframe src=https://e.test></iframe>""#;

fn refused_markup() -> Vec<(String, String)> {
    let mut refused = named(vec![
        (
            "an img whose error handler sets its own outerHTML",
            r#"<p>x</p><img src=x onerror="outerHTML='&lt;iframe src=https://e.test&gt;&lt;/iframe&gt;'">"#.to_owned(),
        ),
        ("an <iframe> written through octal escapes for <", escaped("octalMarkup")),
        ("an onclick that writes an <iframe> through octal escapes for <", escaped("octalMarkupInOnclick")),
        ("a javascript: URL spelled with an octal escape", escaped("octalLocation")),
        ("a data:text/html href spelled with an octal escape", escaped("octalHref")),
        ("an <iframe> after a handler hashbang written as an octal escape", escaped("octalHandlerHashbang")),
        ("an <iframe> after a written script's hashbang spelled as an octal escape", escaped("octalScriptHashbang")),
        ("an <iframe> written through braced escapes with leading zeros", escaped("longBracedMarkup")),
        ("a javascript: URL spelled with a braced escape with leading zeros", escaped("longBracedLocation")),
        ("an open() whose name is spelled with a braced escape", escaped("bracedName")),
        ("an href whose name is spelled with a four-digit escape", escaped("fourDigitName")),
        ("an innerHTML whose name is spelled with a braced escape", escaped("bracedProperty")),
    ]);
    refused.extend(literal_sinks().into_iter().map(|(name, js)| (name, literal_sink(&js))));
    refused
        .extend(deep_nested_sinks().into_iter().map(|(name, html)| (format!("an <iframe> written {name} deep"), html)));
    let script_iframe = |js: &str| cat(&["<script>", js, "</script>"]);
    refused.extend(named(vec![
        // An on* attribute's value is a handler's body, run when the event fires.
        (
            "a setAttribute onclick whose handler writes an <iframe>",
            r#"<p>x</p><button id=b>Go</button><script>b.setAttribute('onclick', "document.body.innerHTML='<iframe src=https://e.test></iframe>'"); b.click();</script>"#.to_owned(),
        ),
        (
            "a setAttribute onclick whose handler navigates to javascript:",
            r#"<p>x</p><button id=b>Go</button><script>b.setAttribute('onclick', "location='javascript:alert(1)'");</script>"#.to_owned(),
        ),
        (
            "a setAttribute ONCLICK named in a template whose handler navigates to javascript:",
            "<p>x</p><button id=b>Go</button><script>b.setAttribute(`ONCLICK`, \"location='javascript:alert(1)'\");</script>".to_owned(),
        ),
        (
            "a setAttribute onclick named with an octal escape whose handler navigates to javascript:",
            r#"<p>x</p><button id=b>Go</button><script>b.setAttribute('\157nclick', "location='javascript:alert(1)'");</script>"#.to_owned(),
        ),
        (
            "a setAttributeNS onclick whose handler navigates to javascript:",
            r#"<p>x</p><button id=b>Go</button><script>b.setAttributeNS(null, 'onclick', "location='javascript:alert(1)'");</script>"#.to_owned(),
        ),
        (
            "a setAttribute.call onclick whose handler navigates to javascript:",
            r#"<p>x</p><button id=b>Go</button><script>Element.prototype.setAttribute.call(b, 'onclick', "location='javascript:alert(1)'");</script>"#.to_owned(),
        ),
        (
            "a setAttribute onclick whose handler hides a sink behind a hashbang",
            "<p>x</p><button id=b>Go</button><script>b.setAttribute('onclick', '#!/x/ `\\nlocation=\"javascript:alert(1)\"\\n//`');</script>".to_owned(),
        ),
        (
            "a setAttribute.call href to a javascript: URL",
            "<p>x</p><a id=b>x</a><script>Element.prototype.setAttribute.call(b, 'href', 'javascript:alert(1)');</script>".to_owned(),
        ),
        ("a <base> whose earlier attribute quotes a <", r#"<base data-x="<" href="https://evil.test/">"#.to_owned()),
        ("a <link> whose title holds a <", r#"<link title="a<b" rel=stylesheet href=https://evil.test/a.css>"#.to_owned()),
        ("an <object> whose title is a <", r#"<object title="<" data=https://evil.test/x.svg></object>"#.to_owned()),
        ("a refresh <meta> whose URL ends in <", r#"<meta content="0;url=https://evil.test/?<" http-equiv=refresh>"#.to_owned()),
        ("an <iframe> whose title is a <", r#"<iframe title="<" src="https://evil.test/"></iframe>"#.to_owned()),
        ("a <script src> after a quoted <", r#"<script data-x="<" src="https://evil.test/a.js"></script>"#.to_owned()),
        ("window.open of a javascript: URL", r#"<script>window.open("javascript:alert(1)")</script>"#.to_owned()),
        ("setAttribute href to a javascript: URL", "<script>a.setAttribute('href', 'javascript:alert(1)')</script>".to_owned()),
        ("location set to a javascript: URL", "<script>location.href = `javascript:alert(1)`</script>".to_owned()),
        ("an element src set to data:text/html", r#"<script>frame.src = "data:text/html,<b>x</b>"</script>"#.to_owned()),
        ("an entity-encoded javascript: href", r#"<a href="&#106;avascript&colon;alert(1)">x</a>"#.to_owned()),
        ("a javascript: href split by a tab", "<a href=\"java\tscript:alert(1)\">x</a>".to_owned()),
        ("an svg xlink:href to javascript:", r#"<svg><a xlink:href="javascript:alert(1)"><text>x</text></a></svg>"#.to_owned()),
        ("an onclick that navigates to javascript:", r#"<button onclick="location='javascript:alert(1)'">Go</button>"#.to_owned()),
        ("a stylesheet url() of javascript:", "<style>.x { background: url('javascript:alert(1)') }</style>".to_owned()),
        ("an unquoted remote img src", "<img src=https://evil.test/x.png>".to_owned()),
        (
            "an <iframe> after a comment that opens a quoted value",
            r#"<!-- <p title=" --><iframe src="https://evil.test/"></iframe><!-- " -->"#.to_owned(),
        ),
        (
            "a javascript: link after a comment that opens a script",
            r#"<!--<script>--><a href="javascript:alert(1)">x</a><!--</script>-->"#.to_owned(),
        ),
        (
            "a <base> after a <textarea> that holds a script tag",
            r#"<textarea><script></textarea><base href="https://evil.test/"><textarea></script></textarea>"#.to_owned(),
        ),
        (
            "a refresh <meta> after a <title> that holds a style tag",
            r#"<title><style></title><meta http-equiv="refresh" content="0;url=https://evil.test/"><title></style></title>"#.to_owned(),
        ),
        (
            "an <embed> after a bogus comment that opens a quote",
            r#"<? <p title=" ><embed src="https://evil.test/x"><? " >"#.to_owned(),
        ),
        ("an <embed> inside an svg <style>", r#"<svg><style><embed src="https://evil.test/x"></style></svg>"#.to_owned()),
        (
            "a refresh <meta> inside an svg <style>",
            r#"<svg><style><meta http-equiv="refresh" content="0;url=https://evil.test/"></style></svg>"#.to_owned(),
        ),
        ("an <embed> inside an svg <script>", r#"<svg><script><embed src="https://evil.test/x"></script></svg>"#.to_owned()),
        ("an svg <script> that loads by href", r#"<svg><script href="https://evil.test/a.js"></script></svg>"#.to_owned()),
        (
            "an svg <set> of href to javascript:",
            r#"<svg><a><set attributeName="href" to="javascript:alert(1)"/><text>x</text></a></svg>"#.to_owned(),
        ),
        (
            "an svg <animate> through javascript: values",
            r##"<svg><a><animate attributeName="xlink:href" values="#a; javascript:alert(1)"/><text>x</text></a></svg>"##.to_owned(),
        ),
        (
            "an svg <set> of a prefixed href to javascript:",
            r#"<svg><a><set attributeName="q:href" to="javascript:alert(1)"/><text>x</text></a></svg>"#.to_owned(),
        ),
        ("a location built from joined strings", r#"<script>location.href = "java" + "script:alert(1)"</script>"#.to_owned()),
        ("a bracketed href set to a javascript: URL", r#"<script>a["href"] = "javascript:alert(1)"</script>"#.to_owned()),
        ("a javascript: URL in escaped string characters", r#"<script>link.href = "\x6aavascript:alert(1)"</script>"#.to_owned()),
        (
            "innerHTML that writes an <iframe>",
            r#"<script>document.body.innerHTML = "<iframe src=https://evil.test/></iframe>"</script>"#.to_owned(),
        ),
        (
            "insertAdjacentHTML that writes a javascript: link",
            r#"<script>el.insertAdjacentHTML('beforeend', `<a href="javascript:alert(1)">x</a>`)</script>"#.to_owned(),
        ),
        (
            "document.write of a <base>",
            r#"<script>document.write("<base href=https://evil.test/>")</script>"#.to_owned(),
        ),
        (
            "a javascript: URL after a regex that follows an if head",
            "<script>if (x) /\"/.test(y); location='javascript:alert(1)'</script>".to_owned(),
        ),
        (
            "a javascript: URL after a regex that follows a while head",
            "<script>while (x) /'/.exec(y); location='javascript:alert(1)'</script>".to_owned(),
        ),
        (
            "a javascript: URL after a regex that follows a for await head",
            "<script>for await (const x of y) /`/.test(x); location='javascript:alert(1)'</script>".to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a with method call",
            r#"<script>[1,2].with(0,3) /1; document.body.innerHTML = "<iframe src=https://evil.test/></iframe>"; 2/ 1</script>"#.to_owned(),
        ),
        (
            "a javascript: URL after a division that follows an if method call",
            "<script>o.if() /1; location='javascript:alert(1)'; 2/ 1</script>".to_owned(),
        ),
        (
            "a javascript: URL after a division that follows a for method call",
            "<script>o?.for() /1; location='javascript:alert(1)'; 2/ 1</script>".to_owned(),
        ),
        (
            "a javascript: URL after a division that follows a while method call",
            "<script>o.while(x) /1; location='javascript:alert(1)'; 2/ 1</script>".to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows an if method call",
            r#"<button onclick="o.if() /1; location='javascript:alert(1)'; 2/ 1">Go</button>"#.to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows a with method call",
            r#"<button onclick="[1,2].with(0,3) /1; location='javascript:alert(1)'; 2/ 1">Go</button>"#.to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows a for method call",
            r#"<button onclick="o.for() /1; location='javascript:alert(1)'; 2/ 1">Go</button>"#.to_owned(),
        ),
        // A / that could start a regex or divide: each is a division in real
        // JavaScript, so the sink between the two slashes runs.
        (
            "an <iframe> written after a division that follows an object literal",
            r#"<script>var a={}/1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a postfix increment",
            r#"<script>var i=0; var a=i++ /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a property named of",
            r#"<script>var o={of:4}; var a=o.of /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a variable named of",
            r#"<script>var of=4; var a=of /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a variable named yield",
            r#"<script>var yield=4; var a=yield /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a variable named await",
            r#"<script>var await=4; var a=await /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a property named in",
            r#"<script>var o={in:4}; var a=o.in /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "an <iframe> written after a division that follows a property named return",
            r#"<script>var o={return:4}; var a=o.return /1; document.body.innerHTML="<iframe src=https://e.test></iframe>"; var b=2/ 1;</script>"#.to_owned(),
        ),
        (
            "a javascript: URL after a division that follows a template literal",
            "<script>var t=`a${1}b` /1; location='javascript:alert(1)'; var b=2/ 1;</script>".to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows an object literal",
            r#"<button onclick="var a={}/1; location='javascript:alert(1)'; var b=2/ 1">Go</button>"#.to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows a postfix increment",
            r#"<button onclick="var i=0; var a=i++ /1; location='javascript:alert(1)'; var b=2/ 1">Go</button>"#.to_owned(),
        ),
        (
            "an onclick that navigates after a division that follows a variable named of",
            r#"<button onclick="var of=4; var a=of /1; location='javascript:alert(1)'; var b=2/ 1">Go</button>"#.to_owned(),
        ),
        // <!-- anywhere and --> at the start of a line begin a line comment in a
        // classic script or handler, so the /* after them opens nothing.
        (
            "an <iframe> written after an HTML-like comment opener",
            "<script><!-- /*\ndocument.body.innerHTML=\"<iframe src=https://e.test></iframe>\";\n// */</script>".to_owned(),
        ),
        (
            "an <iframe> written after an HTML-like comment closer at a line start",
            "<script>var z=1;\n--> /*\ndocument.body.innerHTML=\"<iframe src=https://e.test></iframe>\";\n// */</script>".to_owned(),
        ),
        (
            "an onclick that navigates after an HTML-like comment opener",
            "<button onclick=\"<!-- /*\nlocation='javascript:alert(1)'\n// */\">Go</button>".to_owned(),
        ),
        (
            "an <iframe> in a template 2 KB past a division after an object literal",
            script_iframe(&far_template_sink(2100, IFRAME_ASSIGNMENT, "")),
        ),
        (
            "an <iframe> in a template 4 KB past a division after an object literal",
            script_iframe(&far_template_sink(4000, IFRAME_ASSIGNMENT, "")),
        ),
        (
            "an <iframe> in a template 2 KB past a regex-like division followed by in",
            script_iframe(&far_template_sink(2100, IFRAME_ASSIGNMENT, " in o")),
        ),
        (
            "an <iframe> after a regex that a class extends",
            "<script>class A extends /`/.constructor {}\ndocument.body.innerHTML=\"<iframe src=https://e.test></iframe>\";\n// `</script>".to_owned(),
        ),
        (
            "an <iframe> after a regex that a module exports by default",
            "<script type=\"module\">export default /`/;\ndocument.body.innerHTML=\"<iframe src=https://e.test></iframe>\";\n// `</script>".to_owned(),
        ),
        // A private name spells a keyword but is a name: the / after it divides.
        (
            "an <iframe> after a division by a private field named default",
            "<script>class A{#default=1;m(){var q=this.#default/1; document.body.innerHTML=\"<iframe src=https://e.test></iframe>\"; return 0//\n}}new A().m();</script>".to_owned(),
        ),
        (
            "an <iframe> after a division by a private field named return",
            "<script>class A{#return=1;m(){var q=this.#return/1; document.body.innerHTML=\"<iframe src=https://e.test></iframe>\"; return 0//\n}}new A().m();</script>".to_owned(),
        ),
        (
            "an <iframe> after a division by a private field read through ?.",
            "<script>class A{#typeof=1;m(){var q=this?.#typeof/1; document.body.innerHTML=\"<iframe src=https://e.test></iframe>\"; return 0//\n}}new A().m();</script>".to_owned(),
        ),
        (
            "an <iframe> after a division by a private method named if",
            "<script>class A{#if(){return 4} m(){var q=this.#if()/1; document.body.innerHTML=\"<iframe src=https://e.test></iframe>\"; return 0//\n}} new A().m();</script>".to_owned(),
        ),
        // A #! at the very start of a script is a line comment, so the rest of
        // that line opens no template, string or comment.
        ("an <iframe> after a hashbang that names a template", hashbang("template")),
        ("an <iframe> after a hashbang that names a block comment", hashbang("blockComment")),
        ("an <iframe> after a hashbang in a module", hashbang("module")),
        ("an <iframe> after a hashbang that follows a byte order mark", hashbang("byteOrderMark")),
        ("an <iframe> after a hashbang that starts an svg onload", hashbang("svgOnload")),
        ("an <iframe> after a hashbang written as &#35;! that starts an img onerror", hashbang("imgOnerrorEntity")),
        ("an <iframe> after a handler hashbang ended by a line separator", hashbang("handlerLineSeparator")),
        ("an <iframe> after a handler hashbang that names a block comment", hashbang("handlerBlockComment")),
        ("an <iframe> after a hashbang that starts a handler written by innerHTML", hashbang("handlerInInnerHtml")),
        (
            "an onclick that navigates from a template 2 KB past a division after an object literal",
            cat(&["<button onclick=\"", &far_template_sink(2100, "location='javascript:alert(1)'", ""), "\">Go</button>"]),
        ),
        (
            "an onclick that navigates from a template 4 KB past a division after an object literal",
            cat(&["<button onclick=\"", &far_template_sink(4000, "location='javascript:alert(1)'", ""), "\">Go</button>"]),
        ),
    ]));
    refused
}

fn admitted_markup() -> Vec<(String, String)> {
    named(vec![
        ("an aria-label that names JavaScript", r#"<svg><rect aria-label="JavaScript: 41%"></rect></svg>"#.to_owned()),
        ("an option value that names JavaScript", r#"<select><option value="JavaScript: 41%">JS</option></select>"#.to_owned()),
        ("a script that writes JavaScript: into a label", r#"<script>el.textContent = "JavaScript: 41%";</script>"#.to_owned()),
        ("a script comparison against base", "<script>const ok = i<base && i>0;</script>".to_owned()),
        ("a script comparison against link", "<script>if (n<link || n>9) draw();</script>".to_owned()),
        (
            "a script string that holds a URL",
            r#"<script>const src = "https://example.com/data.csv"; label.textContent = src;</script>"#.to_owned(),
        ),
        (
            "a string replace of the word javascript:",
            r#"<script>label.textContent = name.replace("javascript:", "");</script>"#.to_owned(),
        ),
        ("a title attribute that quotes a tag", r#"<p title="<iframe src=https://evil.test>">Embeds are refused</p>"#.to_owned()),
        ("a baseline element name", r#"<svg><text dominant-baseline="middle">x</text></svg>"#.to_owned()),
        ("a cited https link", r#"<a href="https://example.com/docs">cite</a>"#.to_owned()),
        ("a code sample that shows an <iframe> as text", r#"<pre><code>&lt;iframe src="https://x"&gt;</code></pre>"#.to_owned()),
        ("a script string that holds a tag", r#"<script>const s = "<iframe>"; el.textContent = s;</script>"#.to_owned()),
        ("a comment that holds a tag", r#"<!-- <iframe src="https://evil.test/"> was here -->"#.to_owned()),
        ("a script loop bound named like a tag", "<script>for (let i=0;i<iframes;i++){}</script>".to_owned()),
        ("an svg <use> of a local id", r##"<svg><use href="#a"/></svg>"##.to_owned()),
        ("a data: PNG image", r#"<img src="data:image/png;base64,AAAA">"#.to_owned()),
        (
            "an svg <set> of a fill named javascript:",
            r#"<svg><rect><set attributeName="fill" to="javascript:"/></rect></svg>"#.to_owned(),
        ),
        (
            "an svg <set> of an attribute whose name ends in href",
            r#"<svg><rect><set attributeName="data-href" to="javascript:"/></rect></svg>"#.to_owned(),
        ),
        (
            "innerHTML that writes a label naming JavaScript",
            r#"<script>legend.innerHTML = "<b>JavaScript: 41%</b>";</script>"#.to_owned(),
        ),
        (
            "a division after a parenthesized value",
            r#"<script>var r = (a) / 2; var s = "/"; location='https://x';</script>"#.to_owned(),
        ),
        ("a division inside an if body", r#"<script>if (x) { y = (a + b) / "2"; }</script>"#.to_owned()),
        (
            "a regex after a block",
            "<script>if (ok) { draw(); } /^#/.test(location.hash) && open(); var w = n++ / 2;</script>".to_owned(),
        ),
        (
            "a division after a template literal",
            "<script>var h = `${rows}` / 2; label.textContent = h + ' rows';</script>".to_owned(),
        ),
        (
            "a class with private fields that divides them and checks a brand with in",
            "<script>class Meter { #count = 3; #max = 8; #brand = true; static is(o) { return #brand in o; } ratio() { return this.#count / this.#max; } }\nconst m = new Meter(); bar.style.width = m.ratio() * 100 + '%'; label.textContent = Meter.is(m) ? `${m.ratio()} / 1` : '';</script>".to_owned(),
        ),
        (
            "escaped strings that decode to digits, a null and a copyright sign",
            cat(&[
                r"<script>label.textContent = '\0' + ' v1.0 \251 2026 \8\9'; legend.innerHTML = '<b>\61\62</b>'; note.textContent = ",
                r"`\0 rows`;</script>",
            ]),
        ),
        (
            "setAttribute handlers that toggle, open an https page or label with markup, and a title that names javascript:",
            r#"<button id=b>Go</button><script>b.setAttribute('onclick', 'toggle()'); b.setAttributeNS(null, 'onmouseover', "location='https://example.com/'"); b.setAttribute('onfocus', "legend.innerHTML='<b>Hi</b>'"); b.setAttribute('title', "location='javascript:alert(1)'"); fn.call(o, 'onclick', "location='javascript:alert(1)'");</script>"#.to_owned(),
        ),
        (
            "values that reach no sink: a statement after an href on the next line, a key after an href key, wrapped labels and an attribute node that is not a handler",
            literal_sink(
                &[
                    "a.href = next",
                    "label.textContent = 'javascript: is a URL scheme'",
                    "const link = {href: '#top', label: 'javascript: links'}",
                    "legend.innerHTML = ready ? '<b>Ready</b>' : ('<i>Waiting</i>')",
                    "a.href = '#' + (hash || 'javascript: notes')",
                    "a.attributes.title.value = 'javascript: notes'",
                    "const t = document.createAttribute('title')",
                    "note.textContent = String.raw`<iframe>`",
                ]
                .join("\n"),
            ),
        ),
        (
            "markup and URLs built by joining strings with values",
            literal_sink(
                &[
                    r#"list.innerHTML = '<a href="' + url + '">' + label + '</a>'"#,
                    "row.innerHTML = '<td>' + v + '</td>'",
                    r#"pic.innerHTML = '<img alt="" src="data:image/png;base64,' + b64 + '">'"#,
                    "location.href = base + '?q=' + encodeURIComponent(q)",
                    "location.href = base + 'javascript: notes'",
                    "location.href = base + ('java') + 'script: notes'",
                    "location.href = (base + 'java') + 'script: notes'",
                    "location.assign('/notes/' + id + ('java') + 'script:')",
                    "a.href = `/search?q=${q}&page=${''}1`",
                ]
                .join("\n"),
            ),
        ),
        (
            "calls that pass no sink a value: .call of a plain function or of replace, a bound function with arguments, a title spread into setAttribute and keys that are not sinks",
            literal_sink(
                &[
                    r#"fn.call(o, 'onclick', "location='javascript:alert(1)'")"#,
                    "label.textContent = String.prototype.replace.call(name, 'javascript:', '')",
                    // Bound with its name, this sets title to "onclick".
                    r#"b.setAttribute.bind(b, 'title')('onclick', "location='javascript:alert(1)'")"#,
                    "b.setAttribute(...['title', 'javascript: notes'])",
                    "(0, console.log)('<iframe src=https://e.test></iframe>')",
                    "Object.assign(settings, {value: 'javascript: notes', location: '#home'})",
                    "if (ready) ('javascript: notes').length",
                    "b.getAttributeNodeNS(null, 'title').value = 'javascript: notes'",
                ]
                .join("\n"),
            ),
        ),
        // XML in no HTML, SVG or MathML namespace builds no element the page runs
        // or loads, and DOMParser throws for a type it does not know.
        (
            "a script that reads an RSS feed, an Atom feed and a config file with DOMParser",
            literal_sink(
                &[
                    r#"const rss = new DOMParser().parseFromString('<rss version="2.0"><channel><title>News</title><link>https://example.com/</link><item><title>A &amp; B</title><link>https://example.com/a</link></item></channel></rss>', 'text/xml')"#,
                    r#"const atom = new DOMParser().parseFromString(`<feed xmlns="http://www.w3.org/2005/Atom"><link href="https://example.com/"/><entry><title>${title}</title></entry></feed>`, 'application/xml')"#,
                    r#"const config = new DOMParser().parseFromString('<config><script src="https://e.test/x.js"/><iframe src="https://e.test"/></config>', "text/xml")"#,
                    r#"const none = new DOMParser().parseFromString('<iframe src="https://e.test"></iframe>', 'text/plain')"#,
                    // XHTML and SVG types parse XML too: without a namespace these are plain XML elements.
                    r#"const page = new DOMParser().parseFromString('<page><title>Notes</title><iframe src="https://e.test"/></page>', 'application/xhtml+xml')"#,
                    // An SVG icon's <title> and <style> hold only text, which HTML reads as XML does.
                    r##"const icon = new DOMParser().parseFromString('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><title>Close &amp; exit</title><style><![CDATA[ .a > path { fill: currentColor } ]]></style><path class="a" d="M4 12h16"/><a href="#top"><circle r="2"/></a></svg>', 'image/svg+xml')"##,
                    // XML builds nothing from a comment, so what one names is not read.
                    r#"const notes = new DOMParser().parseFromString('<svg xmlns="http://www.w3.org/2000/svg"><!-- note: icons never use <script> --><!--Note:style is inline--><style><!--TODO:link to docs--> path { fill: red }</style><path d="M0 0"/></svg>', 'image/svg+xml')"#,
                    r#"const doc = new DOMParser().parseFromString('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><body><p>Hi</p></body></html>', 'application/xhtml+xml')"#,
                    "label.textContent = rss.querySelector('item title').textContent + atom.title + config.documentElement.childElementCount + page.title",
                    "document.body.append(icon.documentElement, doc.body.firstChild, notes.documentElement)",
                ]
                .join("\n"),
            ),
        ),
        // A handler past the depth cap with no string in it has nothing to write.
        (
            "setAttribute handlers nested four deep whose innermost one only removes its button",
            NestedLayers::SetAttribute.build(4, "this.remove()"),
        ),
        (
            "names spelled with escapes that are not sinks",
            r"<script>const \u{6C}abel = document.body; \u{6C}abel.textContent = 'ready'; a.\u{74}itle = 'javascript: notes';</script>".to_owned(),
        ),
        // A hashbang line is a comment, so what it names never runs.
        (
            "a script whose hashbang line names a javascript: URL",
            "<script>#!/usr/bin/env node location='javascript:void 0'\nlabel.textContent = 'ready';</script>".to_owned(),
        ),
        // Read as a regex, `/ 2; … rows /` would be followed by a name (`$`): a syntax
        // error, so only the division reading can run. Followed to the end, each
        // such line would cost the rest of a 60 KB script.
        (
            "a division after an increment with a template later on the line, repeated through a long script",
            cat(&["<script>", &repeated_line("i++ / 2; const t = `${rows} rows / ${cols} cols`;"), "</script>"]),
        ),
    ])
}

// Full documents whose wrapped fragment carries a load that the document as
// written hides: the wrapper cuts out the first <body>...</body> (or the
// head's inline scripts) by text, wherever the parser would have put it.
fn hidden_by_the_document() -> Vec<(String, String)> {
    named(vec![
        ("a <body> inside a <textarea>", r#"<textarea><body><a href="javascript:alert(1)">x</a></body></textarea>"#.to_owned()),
        ("a <body> inside a comment", r#"<!-- <body> <a href="javascript:alert(1)">x</a> </body> -->"#.to_owned()),
        ("a <body> inside a <title>", r#"<title><body><iframe src="https://evil.test/"></iframe></body></title>"#.to_owned()),
        ("a <body> inside a script string", r#"<script>var s = "<body><a href='javascript:alert(1)'>x</a></body>";</script>"#.to_owned()),
        ("a <body> inside a style comment", r#"<style>/* <body><a href="javascript:alert(1)">x</a></body> */</style>"#.to_owned()),
        ("a <body> inside an attribute value", r#"<p title="<body><a href='javascript:alert(1)'>x</a></body>">x</p>"#.to_owned()),
        (
            "a head script inside a comment",
            "<!doctype html><head><!-- <script>location='javascript:alert(1)'</script> --></head><body>x</body>".to_owned(),
        ),
        (
            "a head style inside a <title>",
            "<!doctype html><head><title><style>a{background:url(javascript:alert(1))}</style></title></head><body>x</body>".to_owned(),
        ),
    ])
}

// --- Tests ---

/// ts: wrapper injects guest CSP, sandbox contract, and host library protocol
#[test]
fn wrapper_injects_guest_csp_sandbox_contract_and_host_library_protocol() {
    let document = wrap("<p>hello</p><canvas id=\"c\"></canvas>", TITLE).expect("wrap");
    assert!(document.contains(&format!("content=\"{GENERATIVE_UI_GUEST_CSP}\"")));
    assert!(document.contains(&format!("{GENERATIVE_UI_PROTOCOL_SCHEME}://chart.js")));
    assert!(document.contains("<p>hello</p>"));
    assert_eq!(GENERATIVE_UI_IFRAME_SANDBOX, "allow-scripts");
    assert!(!GENERATIVE_UI_IFRAME_SANDBOX.contains("allow-same-origin"));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("connect-src 'none'"));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("frame-src 'none'"));
}

/// ts: wrapper keeps inline head styles from a complete HTML document
#[test]
fn wrapper_keeps_inline_head_styles_from_a_complete_html_document() {
    let document =
        wrap("<!DOCTYPE html><html><head><style>h1{color:red}</style></head><body><h1>Chart</h1></body></html>", TITLE)
            .expect("wrap");
    assert!(document.contains("h1{color:red}"));
    assert!(document.contains("<h1>Chart</h1>"));
}

/// ts: the wrapper keeps head styles and scripts without a src, in order, and drops the rest of the head
#[test]
fn the_wrapper_keeps_head_styles_and_scripts_without_a_src_in_order_and_drops_the_rest_of_the_head() {
    let document = wrap(
        "<!doctype html><html><head><title>t</title><style data-src=x>b{}</style><script>var a=1</script><STYLE>i{}</STYLE></head><body><p>x</p></body></html>",
        TITLE,
    )
    .expect("wrap");
    let body = &document[document.rfind("<body>").expect("body")..];
    assert!(!body.contains("b{}"));
    assert!(!body.contains("<title>"));
    let at = |needle: &str| body.find(needle).map_or(-1, |index| index as i64);
    assert!(at("<script>var a=1</script>") < at("<STYLE>i{}</STYLE>"));
    assert!(at("<STYLE>i{}</STYLE>") < at("<p>x</p>"));
}

/// ts: streaming a visual up to the size cap in small chunks takes linear time and shows only checked text
#[test]
fn streaming_a_visual_up_to_the_size_cap_in_small_chunks_takes_linear_time_and_shows_only_checked_text() {
    let unfinished: [(&str, fn(usize) -> String); 7] = [
        ("smilValues", |size| format!(r#"<svg><a><animate attributeName="href" values="{}"#, ";".repeat(size))),
        ("urlValue", |size| format!(r#"<a href="{}"#, " ".repeat(size))),
        ("handler", |size| format!(r#"<p onclick="{}"#, "x;".repeat(size / 2))),
        ("attributeName", |size| format!("<p {}", "x".repeat(size))),
        ("comment", |size| format!("<!--{}", "x".repeat(size))),
        ("script", |size| format!("<script>{}", "x;".repeat(size / 2))),
        ("word", |size| format!("<p>{}", "x".repeat(size))),
    ];
    for (shape, build) in unfinished {
        assert_scales_linearly(
            shape,
            &|size| {
                let html = build(size);
                assert_eq!(stream_in_chunks(&html, 64), shown_whole(&html));
            },
            // Just under a quarter of the cap, so four times it with the opening
            // tag still fits.
            131_040,
            100.0,
        );
    }
    // A refusal in an unfinished tag still stops the draft before the tag
    // ends, and the refused URL is never handed back to show.
    let refused = format!("<p>Chart</p><a href=\"javascript:{}", "x".repeat(100_000));
    let streamed = stream_in_chunks(&refused, 64);
    assert!(!streamed.admitted);
    let refused_at = streamed.refused_at.expect("refused at");
    assert!(refused_at < refused.len() / 2, "refused at {refused_at}");
    assert!(refused.starts_with(&streamed.shown));
    assert!(!streamed.shown.contains("javascript:"));
}

const XML_SHAPE_START: &str = r#"<script>new DOMParser().parseFromString('<svg xmlns="http://www.w3.org/2000/svg">"#;
const XML_SHAPE_END: &str = "</svg>', 'image/svg+xml')</script>";

fn fill(size: usize, unit: &str, before: &str, after: &str) -> String {
    let room = size.saturating_sub(before.len() + after.len());
    cat(&[before, &unit.repeat(room / unit.len()), after])
}

fn base36(mut value: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[value % 36]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).expect("ascii")
}

/// ts: checking, wrapping or streaming a visual up to the size cap takes linear time, whatever its shape
#[test]
fn checking_wrapping_or_streaming_a_visual_up_to_the_size_cap_takes_linear_time_whatever_its_shape() {
    let cap = 512 * 1024 - 64;
    let attributes = |count: usize| (0..count).map(|index| format!(" a{}", base36(index))).collect::<String>();
    let deep = cat(&["<div>".repeat(510).as_str(), "</div>".repeat(510).as_str()]);
    let many = format!("<p{}>", attributes(510));
    let reconstruction = format!("<p>{}</p>", (0..500).map(|index| format!("<b x{index}>")).collect::<String>());
    let shapes: Vec<(&str, Box<dyn Fn(usize) -> String>)> = vec![
        ("unclosedHeadScripts", Box::new(|size| fill(size, "<script>", "<head>", "</head>"))),
        ("unclosedHeadStyles", Box::new(|size| fill(size, "<style>", "<head>", "</head>"))),
        ("headScriptTagWithoutEnd", Box::new(|size| fill(size, "<script ", "<head>", "</head>"))),
        ("headScriptsWithAttributes", Box::new(|size| fill(size, "<script x>", "<head>", "</head>"))),
        ("openHeads", Box::new(|size| fill(size, "<head>", "", ""))),
        ("openBodies", Box::new(|size| fill(size, "<body>", "", ""))),
        ("htmlTagsWithoutEnd", Box::new(|size| fill(size, "<html ", "<!doctype html>", ""))),
        ("bodyTagsWithoutEnd", Box::new(|size| fill(size, "<body ", "<!doctype html>", ""))),
        ("htmlEndTagsWithoutEnd", Box::new(|size| fill(size, "</html ", "<html>", ""))),
        ("deepNesting", Box::new(move |size| fill(size, &deep, "", ""))),
        ("manyAttributes", Box::new(move |size| fill(size, &many, "", ""))),
        ("formattingReconstruction", Box::new(move |size| fill(size, "<p>t</p>", &reconstruction, ""))),
        ("scriptStrings", Box::new(|size| fill(size, "x.innerHTML='<p>';", "<script>", "</script>"))),
        // Arrays spread into a call after many literal arguments.
        (
            "spreadsAfterLiterals",
            Box::new(|size| fill(size, "...[", &format!("<script>f({}", "'a',".repeat(size / 8)), "</script>")),
        ),
        // Namespaced XML a script parses, read as HTML element by element.
        (
            "xmlTextElements",
            Box::new(|size| fill(size, "<style>a</style><x:title>t</x:title>", XML_SHAPE_START, XML_SHAPE_END)),
        ),
        ("xmlCdataSections", Box::new(|size| fill(size, "<![CDATA[a]]>", XML_SHAPE_START, XML_SHAPE_END))),
        ("xmlPrefixedLinks", Box::new(|size| fill(size, r##"<a q:href="#a"/>"##, XML_SHAPE_START, XML_SHAPE_END))),
        ("xmlUnclosedTextElements", Box::new(|size| fill(size, "<style ", XML_SHAPE_START, XML_SHAPE_END))),
        ("xmlUnterminatedInstructions", Box::new(|size| fill(size, "<?", XML_SHAPE_START, XML_SHAPE_END))),
        ("xmlUnterminatedDoctypes", Box::new(|size| fill(size, "<!DOCTYPE x ", XML_SHAPE_START, XML_SHAPE_END))),
        // Tags parse5 drops in a <select>, checked as they are read.
        (
            "selectContent",
            Box::new(|size| fill(size, r##"<img src="#" onclick="f(1)"><b x>"##, "<select>", "</select>")),
        ),
        // An <svg> in a <select> is built and read as SVG.
        (
            "selectIcons",
            Box::new(|size| fill(size, r#"<option><svg><path d="M0 0"/></svg>a</option>"#, "<select>", "</select>")),
        ),
        ("cssUrls", Box::new(|size| fill(size, "url(a)", "<style>", "</style>"))),
        ("noscriptBlocks", Box::new(|size| fill(size, "<noscript><p>x</p></noscript>", "", ""))),
        ("contentMovedOutOfTables", Box::new(|size| fill(size, "a<i></i>", "<table>", ""))),
        // The siblings and the moved content both grow with the size.
        (
            "contentMovedPastManySiblings",
            Box::new(|size| fill(size, "<p></p>", "", &format!("<table>{}", "a<i></i>".repeat(size / 64)))),
        ),
    ];
    for (shape, build) in &shapes {
        assert_scales_linearly(
            shape,
            &|size| {
                let html = build(size);
                let admitted = wrap(&html, TITLE).is_ok();
                assert_eq!(
                    stream_in_chunks(&html, 997).admitted,
                    admitted,
                    "{shape}: the draft and the finished visual disagree at {size} characters"
                );
            },
            cap / 4,
            // Under 100 ms at a quarter of the cap leaves 800 ms at the cap; the
            // quadratic shapes this guards against took seconds to minutes there.
            100.0,
        );
    }
}

/// ts: html admission rejects remote scripts, frames, and javascript URLs
#[test]
fn html_admission_rejects_remote_scripts_frames_and_javascript_urls() {
    assert!(validate_generative_ui_html(r#"<script src="https://evil.test/x.js"></script>"#).is_err());
    assert!(validate_generative_ui_html(r#"<iframe src="https://evil.test"></iframe>"#).is_err());
    assert!(validate_generative_ui_html(r#"<a href="javascript:alert(1)">x</a>"#).is_err());
    assert!(validate_generative_ui_html(r#"<img src="https://evil.test/x.png">"#).is_err());
    assert!(validate_generative_ui_html("\0p").is_err());
    assert!(admitted(r#"<a href="https://example.com/docs">cite</a>"#));
    assert!(admitted("<button onclick=\"this.textContent='ok'\">Go</button>"));
    assert!(validate_generative_ui_html(r#"<div style="background:url(javascript:alert(1))"></div>"#).is_err());
    assert!(validate_generative_ui_html(r#"<a href="data:text/html,<b>x</b>">x</a>"#).is_err());
    assert!(validate_generative_ui_html(r#"<base href="https://evil.test/">"#).is_err());
    assert!(validate_generative_ui_html(r#"<link rel="stylesheet" href="https://evil.test/a.css">"#).is_err());
}

/// ts: html admission lets labels and script comparisons through that only look like loads
#[test]
fn html_admission_lets_labels_and_script_comparisons_through_that_only_look_like_loads() {
    let chart = [
        "<h2>Languages</h2>",
        "<ul><li>JavaScript: 41%</li><li>Python: 30%</li><li>The <code>javascript:</code> scheme is blocked</li></ul>",
        "<p>Data as text/html or data: text/html is fine to mention.</p>",
        "<script>",
        "const rows = [1, 2, 3]; const object = rows; const base = 2; const link = 1, frame = 0;",
        "for (let i = 0; i < object.length; i += 1) { if (i<base && frame<link) console.log(i); }",
        "</script>",
    ]
    .concat();
    assert!(admitted(&chart));
}

/// ts: html admission refuses ${name}, finished or streaming
#[test]
fn html_admission_refuses_name_finished_or_streaming() {
    each_case(&refused_markup(), |html| {
        ensure(validate_generative_ui_html(html).is_err(), "validateGenerativeUiHtml admitted it")?;
        ensure(!is_generative_ui_draft_acceptable(html), "isGenerativeUiDraftAcceptable admitted it")
    });
}

/// ts: html admission admits ${name}
#[test]
fn html_admission_admits_name() {
    each_case(&admitted_markup(), |html| {
        ensure(admitted(html), format!("validateGenerativeUiHtml refused it: {}", refusal(html)))?;
        ensure(is_generative_ui_draft_acceptable(html), "isGenerativeUiDraftAcceptable refused it")
    });
}

// An independent reading of what a browser would load: in TS, parse5 builds
// the document tree (as Chromium's parser does) both with scripting on and
// off, and the test walks it for an embedding tag, an external script, a
// refresh <meta>, or an unsafe or remote URL attribute. No HTML5 tree builder
// is in the Rust workspace, so each container's row below is that oracle's
// verdict per payload (1 = the browser's parse loads something), recorded
// from `browserLoadsSomething` in the TS test over the same corpus.
const ORACLE_CONTAINERS: [(&str, &str, &str); 23] = [
    ("", "", "11111100"),
    ("<!--", "-->", "00000000"),
    ("<!-- <p title=\"", "\" -->", "00000000"),
    ("<?", ">", "00000000"),
    ("<textarea>", "</textarea>", "00000000"),
    ("<title>", "</title>", "00000000"),
    ("<style>", "</style>", "00000000"),
    ("<xmp>", "</xmp>", "00000000"),
    ("<noscript>", "</noscript>", "11111100"),
    ("<noscript><p title=\"</noscript>", "\"></noscript>", "11111100"),
    ("<head><noscript>", "</noscript></head>", "11111100"),
    ("<noembed>", "</noembed>", "00000000"),
    ("<noframes>", "</noframes>", "00000000"),
    ("<template>", "</template>", "11111100"),
    ("<table><tr>", "</tr></table>", "11111100"),
    ("<p title=\"", "\">", "00000000"),
    ("<svg><style>", "</style></svg>", "11111100"),
    ("<svg><script>", "</script></svg>", "11111100"),
    ("<svg><![CDATA[", "]]></svg>", "00000000"),
    ("<svg><desc>", "</desc></svg>", "11111100"),
    ("<math><mi>", "</mi></math>", "11111100"),
    ("<math><annotation-xml encoding=\"text/html\">", "</annotation-xml></math>", "11111100"),
    ("<plaintext>", "", "00000000"),
];
const ORACLE_PAYLOADS: [&str; 8] = [
    r#"<iframe src="https://evil.test/"></iframe>"#,
    r#"<base href="https://evil.test/">"#,
    r#"<meta http-equiv="refresh" content="0;url=https://evil.test/">"#,
    r#"<script src="https://evil.test/a.js"></script>"#,
    r#"<a href="javascript:alert(1)">x</a>"#,
    r#"<img src="https://evil.test/a.png">"#,
    "<p>Revenue up 4%</p>",
    r#"<svg><rect aria-label="JavaScript: 41%"></rect></svg>"#,
];

/// ts: html admission refuses exactly what a browser's parse of the markup would load
#[test]
fn html_admission_refuses_exactly_what_a_browsers_parse_of_the_markup_would_load() {
    let mut refused = 0;
    let mut failures = Vec::new();
    for (open, close, verdicts) in ORACLE_CONTAINERS {
        for (payload, verdict) in ORACLE_PAYLOADS.iter().zip(verdicts.chars()) {
            let html = format!("<p>Lead</p>{open}{payload}{close}<p>Tail</p>");
            let expected = verdict == '1';
            let admitted = validate_generative_ui_html(&html).is_ok();
            let wanted = if expected { "should refuse" } else { "should admit" };
            if admitted == expected {
                failures.push(format!("{wanted} {html}"));
            }
            if is_generative_ui_draft_acceptable(&html) == expected {
                failures.push(format!("draft verdict for {html}"));
            }
            // Streamed a few characters at a time, a draft refuses at least as much
            // (a tag still being written counts before the parser may drop it).
            if expected && stream_in_chunks(&html, 3).admitted {
                failures.push(format!("streamed draft verdict for {html}"));
            }
            if expected {
                refused += 1;
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    // The corpus exercises both verdicts.
    assert!(refused > 20 && refused < ORACLE_CONTAINERS.len() * ORACLE_PAYLOADS.len() - 20);
}

/// ts: html admission names the XML a script parses that it cannot read as the browser does, and what to change
#[test]
fn html_admission_names_the_xml_a_script_parses_that_it_cannot_read_as_the_browser_does_and_what_to_change() {
    let x = XHTML_NS;
    let e = XML_ERROR_IMG;
    let declarations_message =
        re(r"DOCTYPE internal subset, an <!ENTITY> or an <!ATTLIST> declaration\. Remove the DOCTYPE internal subset");
    let declared = literal_sink(&parsed_xml(r#"<!DOCTYPE r [<!ENTITY e "<img src=x>">]><r>&e;</r>"#, "text/xml"));
    assert!(declarations_message.is_match(&refusal(&declared)), "{}", refusal(&declared));
    let cdata = literal_sink(&parsed_xml(&format!(r#"<r xmlns="{x}"><![CDATA[ <x> ]]></r>"#), "image/svg+xml"));
    assert!(
        re(r"names the XHTML, SVG or MathML namespace, so it is checked as HTML.*Give those elements text only")
            .is_match(&refusal(&cdata)),
        "{}",
        refusal(&cdata)
    );
    // HTML ends a processing instruction or DOCTYPE at its first >, so what
    // XML reads as the rest of it HTML reads as markup.
    let instruction = literal_sink(&parsed_xml(&format!(r#"<r xmlns="{x}"><?x > <!-- ?>{e}<!-- --></r>"#), "text/xml"));
    let doctype = literal_sink(&parsed_xml(
        &format!(r#"<!DOCTYPE r SYSTEM "a>b<!--"><r xmlns="{x}"><!-- -->{e}</r>"#),
        "text/xml",
    ));
    for html in [&instruction, &doctype] {
        assert!(
            re(r"processing instruction or DOCTYPE holding < or >.*Remove the < and > from the processing instruction or DOCTYPE")
                .is_match(&refusal(html)),
            "{}",
            refusal(html)
        );
    }
    for html in [&declared, &cdata, &instruction, &doctype] {
        assert!(!is_generative_ui_draft_acceptable(html), "{html}");
    }
    // A < or > in a DOCTYPE's quoted ID does not hide the internal subset after
    // it, which XML reads and HTML ends at the first >.
    let subsets = [
        literal_sink(&parsed_xml(
            &format!(r#"<!DOCTYPE r SYSTEM "a>b<!--" []><r xmlns="{x}">{e}<!-- --></r>"#),
            "text/xml",
        )),
        literal_sink(&parsed_xml(
            &format!(r#"<!DOCTYPE r PUBLIC 'p' 'a>b<!--' [ ]><r xmlns="{x}">{e}<!-- --></r>"#),
            "text/xml",
        )),
        literal_sink(&parsed_xml(
            &format!(r#"<!DOCTYPE r SYSTEM "a<b" [<!ELEMENT r ANY>]><r xmlns="{x}">{e}</r>"#),
            "image/svg+xml",
        )),
        literal_sink(&parsed_xml(
            &format!(r#"<!DOCTYPE html SYSTEM "a><!--" []><html xmlns="{x}"><body>{e}</body></html>"#),
            "application/xhtml+xml",
        )),
    ];
    for html in &subsets {
        assert!(declarations_message.is_match(&refusal(html)), "{html}");
        assert!(!is_generative_ui_draft_acceptable(html), "{html}");
        for chunk in [1, 7, 64] {
            assert!(!stream_in_chunks(html, chunk).admitted, "{html} streamed by {chunk}");
        }
    }
    for html in [
        literal_sink(&parsed_xml(
            r#"<!DOCTYPE rss SYSTEM "feed[1].dtd"><rss><channel><title>t</title></channel></rss>"#,
            "text/xml",
        )),
        literal_sink(&parsed_xml(
            &format!(
                r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="{x}"><body><p>Hi</p></body></html>"#
            ),
            "application/xhtml+xml",
        )),
    ] {
        assert!(admitted(&html), "{html}");
        assert!(is_generative_ui_draft_acceptable(&html), "{html}");
    }
    let declarations = literal_sink(&parsed_xml(
        &format!(
            r#"<?xml version="1.0"?><?xml-stylesheet href="a.xsl" type="text/xsl"?><!DOCTYPE note SYSTEM "note.dtd"><r xmlns="{x}"><!-- note --><p>Hi</p></r>"#
        ),
        "text/xml",
    ));
    assert!(admitted(&declarations));
    assert!(is_generative_ui_draft_acceptable(&declarations));
}

/// ts: html admission reads the elements a <select> holds as Chromium builds them, written or set by a script, finished or streaming
#[test]
fn html_admission_reads_the_elements_a_select_holds_as_chromium_builds_them_written_or_set_by_a_script_finished_or_streaming()
 {
    let error_image = r#"<img src=x onerror="location='javascript:alert(1)'">"#;
    let set_by_select =
        |html: &str| format!(r#"<div id="d"></div><script>d.innerHTML = '{}';</script>"#, html.replace('\'', "\\'"));
    let refused: Vec<(&str, String, &str)> = vec![
        ("an image's handler", format!("<select>{error_image}</select>"), r#"found "onerror="#),
        (
            "an image's handler set by a script",
            set_by_select(&format!("<select>{error_image}</select>")),
            "cannot load remote images or scripts",
        ),
        ("a remote image", r#"<select><option>a</option><img src="https://evil.test/a.png"></select>"#.to_owned(), r#"found "src="#),
        ("a frame", r#"<select><iframe src="about:blank"></iframe></select>"#.to_owned(), "cannot include iframes"),
        (
            "an SVG script, which decodes character references",
            "<select><svg><script>location&#61;'javascript:alert(1)'</script></svg></select>".to_owned(),
            r#"found "location="#,
        ),
        (
            "an SVG link in an option",
            r#"<select><option><svg><a href="javascript:alert(1)"><text>t</text></a></svg>Red</option></select>"#.to_owned(),
            r#"found "href="#,
        ),
        (
            "an SVG link set by a script",
            set_by_select(r#"<select><option><svg><a href="javascript:alert(1)"><text>t</text></a></svg>Red</option></select>"#),
            "cannot load remote images or scripts",
        ),
        (
            "an SVG <set> of href",
            r#"<select><option><svg><a><set attributeName="href" to="javascript:alert(1)"/></a></svg></option></select>"#.to_owned(),
            r#"found "to="#,
        ),
        (
            "an image in an SVG <foreignObject>",
            format!("<select><option><svg><foreignObject>{error_image}</foreignObject></svg></option></select>"),
            r"<img> inside an <svg> or <math> in a <select> is read differently by the browser and the check\. Keep only SVG or MathML",
        ),
        (
            "an image in MathML text",
            format!("<select><option><math><mi>{error_image}</mi></math></option></select>"),
            r"<img> inside an <svg> or <math> in a <select>",
        ),
        (
            "a style sheet",
            r#"<select><style>p{background:url("javascript:alert(1)")}</style></select>"#.to_owned(),
            r#"found "url\(\\"javascript:alert\(1\)\\"\)""#,
        ),
        (
            "a style sheet in an SVG <foreignObject>",
            "<select><option><svg><foreignObject><style>p{background:url(javascript:alert(1))}</style></foreignObject></svg></option></select>".to_owned(),
            r"<style> inside an <svg> or <math> in a <select>",
        ),
        // Chromium builds the <div> in the <desc> and leaves the <svg> at </desc>,
        // so it reads the CDATA opener as a comment ending at its first > and
        // builds the image; parse5 drops the <div> and reads the CDATA as text.
        (
            "an image after a <div> in an SVG <desc>",
            format!("<select><svg><desc><div></desc><![CDATA[>{error_image}]]></svg></select>"),
            r"<div> inside an <svg> or <math> in a <select>",
        ),
        (
            "an image after HTML that leaves an <svg>",
            format!("<select><svg><b>x</b><![CDATA[>{error_image}]]></svg></select>"),
            r"<b> inside an <svg> or <math>",
        ),
        (
            "an image after a </p> in an <svg>",
            format!("<select><svg></p><![CDATA[>{error_image}]]></svg></select>"),
            r"</p> inside an <svg> or <math>",
        ),
        // Chromium closes the <svg> at </option> and reads the CDATA opener as a
        // comment ending at its first >, so the image is built.
        (
            "an image after an SVG an option's end tag closes",
            format!("<select><option><svg></option><![CDATA[></select>{error_image}]]></select>"),
            r"</option> inside an <svg> or <math> in a <select> is read differently by the browser and the check\. Keep only SVG or MathML inside an <svg> or <math> in a <select>, closing each with its own end tag",
        ),
        (
            "a script after MathML a <div>'s end tag closes",
            "<select><div><math><mi>x</mi></div><script>location&#61;'#';document.body.innerHTML='<iframe></iframe>'</script></select>".to_owned(),
            r"</div> inside an <svg> or <math>",
        ),
        // Chromium ignores a </select> inside a <foreignObject>, so the <svg>
        // stays open and its <script> decodes &#39;.
        (
            "an SVG script after a </select> in a <foreignObject>",
            "<select><svg><foreignObject></select></foreignObject><script>x='&#39;';document.body.innerHTML='<iframe></iframe>'</script></svg>".to_owned(),
            r"</select> inside an <svg> or <math>",
        ),
        // Chromium reads an <xmp>'s content as text up to </xmp>, so the comment
        // opener is text and the frame is built; parse5 drops the <xmp> and reads
        // a comment that hides the frame.
        (
            "a frame after an <xmp> in an option",
            r#"<select><option><xmp><!--</xmp><iframe src="https://evil.test/"></iframe>--></option></select>"#.to_owned(),
            r"<xmp> in a <select> has content the browser reads as text and the check reads as markup\. Move the <xmp> out of the <select>\.",
        ),
        (
            "an image after a <textarea> in an SVG <foreignObject>",
            format!("<select><svg><foreignObject><textarea><!--</textarea>{error_image}--></foreignObject></svg></select>"),
            r"Move the <textarea> out of the <select>",
        ),
        (
            "an image after a <noframes> in MathML text",
            format!("<select><math><mtext><noframes><!--</noframes>{error_image}--></mtext></math></select>"),
            r"Move the <noframes> out",
        ),
    ];
    let mut failures = Vec::new();
    for (name, html, message) in &refused {
        let error = refusal(html);
        if !re(message).is_match(&error) {
            failures.push(format!("{name}: refusal {error:?} does not match /{message}/"));
        }
        if is_generative_ui_draft_acceptable(html) {
            failures.push(format!("draft verdict for {name}"));
        }
        for chunk in [1, 7, 64] {
            if stream_in_chunks(html, chunk).admitted {
                failures.push(format!("draft verdict for {name} streamed by {chunk}"));
            }
        }
    }
    let icon =
        r#"<svg width="12" height="12" viewBox="0 0 12 12"><circle cx="6" cy="6" r="5"/><path d="M1 1L5 5"/></svg>"#;
    let admitted_html = [
        r#"<select><option>One</option><img src="data:image/png;base64,AA" alt=""><button onclick="this.textContent='x'">b</button></select>"#.to_owned(),
        "<select><template><svg><rect/></svg></template></select><svg><rect/></svg>".to_owned(),
        format!(
            "<style>select,::picker(select){{appearance:base-select}}</style><select><button><selectedcontent></selectedcontent></button><option>{icon} Red</option><option>Blue</option></select>"
        ),
        format!("<select><option>{icon}Red</option></select>"),
        format!("<select><button>{icon}</button><option>A</option></select>"),
        "<select><option>Red</option><style>option{color:red}</style></select>".to_owned(),
        r#"<select><option><svg><style>.c{fill:red}</style><rect class="c" width="4" height="4"/></svg>Red</option></select>"#.to_owned(),
        "<select><option><math><mi>x</mi><mo>=</mo><mn>2</mn></math></option></select>".to_owned(),
        "<template><select><svg><circle r=1></circle></svg></select></template>".to_owned(),
        "<table><tr><td><select><svg><text>t</text></svg><option>a</option></select></td></tr></table>".to_owned(),
        r#"<select><option><svg><title>Red</title><rect width="4" height="4"/></svg>Red</option></select>"#.to_owned(),
        "<select><option><svg><circle r=1></select><p>after</p>".to_owned(),
        "<select><option>Notes</option></select><textarea>x</textarea>".to_owned(),
        "<select><template><xmp>x</xmp></template></select>".to_owned(),
        // An SVG <select> left open: the host's closing markup after the visual
        // does not refuse what the streamed draft admitted.
        "<select><svg><select>C".to_owned(),
        set_by_select(&format!("<select><option>{icon}Red</option></select>")),
    ];
    for html in &admitted_html {
        if !admitted(html) {
            failures.push(format!("{html}: refused: {}", refusal(html)));
        }
        if !is_generative_ui_draft_acceptable(html) {
            failures.push(format!("{html}: draft refused"));
        }
        for chunk in [1, 7, 64] {
            if stream_in_chunks(html, chunk) != shown_whole(html) {
                failures.push(format!("{html} streamed by {chunk}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// ts: html admission refuses an end tag that closes SVG or MathML around open HTML, finished or streaming
#[test]
fn html_admission_refuses_an_end_tag_that_closes_svg_or_mathml_around_open_html_finished_or_streaming() {
    let error_image = r#"<img src=x onerror="location='javascript:alert(1)'">"#;
    let refused = [
        ("an SVG <title>", format!("<div><svg><title><b>x</title><![CDATA[x>{error_image}]]></svg></div>"), "title"),
        ("an SVG <desc>", format!("<div><svg><desc><b>x</desc><![CDATA[x>{error_image}]]></svg></div>"), "desc"),
        ("a MathML <mi>", format!("<div><math><mi><b>x</mi><![CDATA[x>{error_image}]]></math></div>"), "mi"),
        (
            "a MathML <mtext>",
            format!("<div><math><mtext><span>x</mtext><![CDATA[x>{error_image}]]></math></div>"),
            "mtext",
        ),
        (
            "a MathML <annotation-xml>",
            format!(
                r#"<div><math><annotation-xml encoding="text/html"><b>x</annotation-xml><![CDATA[x>{error_image}]]></math></div>"#
            ),
            "annotation-xml",
        ),
        (
            "an SVG <title> around a nested <svg>",
            format!("<svg><title><span><svg><g></title><![CDATA[x>{error_image}]]></svg>"),
            "title",
        ),
    ];
    let mut failures = Vec::new();
    for (name, html, tag) in &refused {
        let message = re(&format!(
            r"</{tag}> ends an SVG or MathML element around an open HTML element, which the browser leaves open\. Close the HTML elements"
        ));
        let error = refusal(html);
        if !message.is_match(&error) {
            failures.push(format!("{name}: refusal {error:?}"));
        }
        if is_generative_ui_draft_acceptable(html) {
            failures.push(format!("draft verdict for {name}"));
        }
        for chunk in [1, 7, 64] {
            if stream_in_chunks(html, chunk).admitted {
                failures.push(format!("draft verdict for {name} streamed by {chunk}"));
            }
        }
    }
    let admitted_html = [
        r#"<svg><title>Chart</title><rect width="4" height="4"/></svg>"#,
        "<math><mtext>x</mtext></math>",
        "<div><svg><title><b>x</b></title><rect/></svg></div>",
        r#"<svg width="100" height="40"><foreignObject width="100" height="40"><div xmlns="http://www.w3.org/1999/xhtml">Hi <b>there</b></div></foreignObject></svg>"#,
        "<svg><foreignObject><div><p>Hi</foreignObject></svg>",
        "<svg><text><tspan>a</tspan></text></svg><b><i>x</b></i>",
    ];
    for html in admitted_html {
        if !admitted(html) {
            failures.push(format!("{html}: refused: {}", refusal(html)));
        }
        if !is_generative_ui_draft_acceptable(html) {
            failures.push(format!("{html}: draft refused"));
        }
        for chunk in [1, 7, 64] {
            if stream_in_chunks(html, chunk) != shown_whole(html) {
                failures.push(format!("{html} streamed by {chunk}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// ts: html admission refuses markup nested or attributed past what a visual needs, finished or streaming
#[test]
fn html_admission_refuses_markup_nested_or_attributed_past_what_a_visual_needs_finished_or_streaming() {
    let attributes = |count: usize| (0..count).map(|index| format!(" a{index}")).collect::<String>();
    let refused = [
        "<div>".repeat(600),
        format!("<p{}>x</p>", attributes(600)),
        (0..600).map(|index| format!("<html b{index}>")).collect::<String>(),
        format!("<table>{}</table>", "a<i></i>".repeat(9000)),
    ];
    for html in &refused {
        let error = refusal(html);
        assert!(error.contains("too complex to check"), "{error:?} for {}", &html[..html.len().min(40)]);
        assert!(!is_generative_ui_draft_acceptable(html));
    }
    let admitted_html = [
        format!("{}x", "<div>".repeat(400)),
        format!("<p{}>x</p>", attributes(400)),
        format!("<table>{}</table>", "a<i></i>".repeat(7000)),
    ];
    for html in &admitted_html {
        assert!(admitted(html), "{}", refusal(html));
        assert!(is_generative_ui_draft_acceptable(html));
    }
}

/// ts: every render path refuses what it would render from ${name}
#[test]
fn every_render_path_refuses_what_it_would_render_from_name() {
    let cannot = |result: Result<String, String>| result.err().is_some_and(|error| error.contains("cannot"));
    each_case(&hidden_by_the_document(), |html| {
        ensure(validate_generative_ui_html(html).err().is_some_and(|error| error.contains("cannot")), "validate")?;
        ensure(cannot(wrap(html, TITLE)), "wrap")?;
        ensure(
            cannot(wrap_generative_ui_html(
                html,
                TITLE,
                None,
                &GenerativeUiWrapOptions { inline: true, ..Default::default() },
            )),
            "wrap inline",
        )?;
        ensure(
            cannot(wrap_generative_ui_html(
                html,
                TITLE,
                None,
                &GenerativeUiWrapOptions { still_image: true, ..Default::default() },
            )),
            "wrap still image",
        )?;
        ensure(cannot(generative_ui_export_document(html, TITLE, &IndexMap::new(), None)), "export")
    });
}

/// ts: a full document's body and head are still rendered when nothing hides in them
#[test]
fn a_full_documents_body_and_head_are_still_rendered_when_nothing_hides_in_them() {
    let html = "<!doctype html><html><head><title>t</title><style>p{color:red}</style></head><body><p title=\"<b>\">x</p><textarea><a></textarea></body></html>";
    assert!(admitted(html), "{}", refusal(html));
    let document = wrap(html, TITLE).expect("wrap");
    assert!(document.contains("<style>p{color:red}</style>\n<p title=\"<b>\">x</p><textarea><a></textarea>\n</body>"));
}

/// ts: a streaming draft cut inside a script or a quoted attribute is read as script or value, not as tags
#[test]
fn a_streaming_draft_cut_inside_a_script_or_a_quoted_attribute_is_read_as_script_or_value_not_as_tags() {
    assert!(is_generative_ui_draft_acceptable("<script>for (let i = 0; i<base && i>0"));
    assert!(is_generative_ui_draft_acceptable(r#"<p title="a <link> tag"#));
    assert!(!is_generative_ui_draft_acceptable("<p>Chart</p><iframe"));
    assert!(!is_generative_ui_draft_acceptable(r#"<a href="javascript:"#));
}

/// ts: a hashbang streamed in pieces, even split between # and !, is still read as a comment
#[test]
fn a_hashbang_streamed_in_pieces_even_split_between_hash_and_bang_is_still_read_as_a_comment() {
    let mut failures = Vec::new();
    for (_, html) in hashbang_sinks() {
        let script_start = html.find("#!").into_iter().chain(html.find("&#35;!")).min().expect("hashbang");
        let script_start = html[..script_start].chars().count();
        for chunk in [1, 3, script_start + 1] {
            if stream_in_chunks(&html, chunk).admitted {
                failures.push(format!("{chunk}-character pieces of {html}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// ts: an escaped sink streamed in pieces, even split inside its escape, is refused
#[test]
fn an_escaped_sink_streamed_in_pieces_even_split_inside_its_escape_is_refused() {
    let mut failures = Vec::new();
    for (_, html) in escaped_sinks() {
        let escape_at = html[..html.find('\\').expect("escape")].chars().count();
        for chunk in [1, 2, 5, escape_at + 2] {
            if stream_in_chunks(&html, chunk).admitted {
                failures.push(format!("{chunk}-character pieces of {html}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// ts: a sink nested past the depth the check reads again is refused, streamed in pieces too
#[test]
fn a_sink_nested_past_the_depth_the_check_reads_again_is_refused_streamed_in_pieces_too() {
    let mut failures = Vec::new();
    for (name, html) in deep_nested_sinks() {
        for chunk in [1, 7, 64] {
            if stream_in_chunks(&html, chunk).admitted {
                failures.push(format!("{chunk}-character pieces of {name}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    for html in [NestedLayers::InnerHtml.build(4, IFRAME_SINK), NestedLayers::SetAttribute.build(4, IFRAME_SINK)] {
        let error = refusal(&html);
        assert!(error.contains("too complex to check"), "{error:?}");
    }
}

/// ts: a sink reached through a split string, a wrapped callee or a shifted argument is refused, streamed in pieces too
#[test]
fn a_sink_reached_through_a_split_string_a_wrapped_callee_or_a_shifted_argument_is_refused_streamed_in_pieces_too() {
    let mut failures = Vec::new();
    for (name, js) in indirect_sinks() {
        for chunk in [1, 7, 64] {
            if stream_in_chunks(&literal_sink(&js), chunk).admitted {
                failures.push(format!("{chunk}-character pieces of {name}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// ts: a refused visual's error quotes the markup that was refused
#[test]
fn a_refused_visuals_error_quotes_the_markup_that_was_refused() {
    let error = refusal(r#"<p>Chart</p><iframe src="https://evil.test/embed"></iframe>"#);
    assert!(error.contains(r#""<iframe src=\"https://evil.test/embed\">""#), "{error}");
    let error = refusal(r#"<p>JavaScript: 41%</p><a href="javascript:alert(1)">x</a>"#);
    assert!(error.contains(r#"found "href=\"javascript:alert(1)\"""#) && !error.contains("remote URLs"), "{error}");
    // Markup a script joins from strings is quoted as joined, since the
    // source never spells it in one piece; one written whole is not.
    for joined in [r#"'<ifr' + 'ame src="https://evil.test/">'"#, r#"'<ifr' + ('ame src="https://evil.test/">')"#] {
        let error = refusal(&format!(r#"<div id="d"></div><script>d.innerHTML = {joined};</script>"#));
        assert!(
            error.contains(r#"found "<iframe src=\"https://evil.test/\">", which a script joins from strings)"#),
            "{error}"
        );
    }
    let error = refusal(r#"<div id="d"></div><script>d.innerHTML = '<iframe src="https://evil.test/">';</script>"#);
    assert!(error.contains(r#"found "<iframe src=\"https://evil.test/\">")"#), "{error}");
    // A handler joined from strings is quoted as the call the source writes, so it is not marked as joined.
    let error = refusal(
        r#"<button id="b"></button><script>b.setAttribute('onclick', 'loca' + "tion='javascript:alert(1)'"); b.click()</script>"#,
    );
    assert!(
        error.contains(r#"found "setAttribute('onclick', 'loca' + \"tion="#) && !error.contains("joins from strings"),
        "{error}"
    );
}

fn host_libraries() -> IndexMap<String, String> {
    libraries(&[
        ("chart.js", "window.Chart = function Chart() {};"),
        ("plotly.js", "window.Plotly = {};"),
        ("katex.js", "window.katex = {};"),
        ("katex.css", "body { font-size: 16px; }"),
    ])
}

/// ts: export inlines host libraries and removes the custom protocol
#[test]
fn export_inlines_host_libraries_and_removes_the_custom_protocol() {
    let exported = generative_ui_export_document("<p>n</p>", TITLE, &host_libraries(), None).expect("export");
    assert!(exported.contains("window.Chart = function Chart"));
    assert!(!exported.contains("aiden-genui://"));
    assert!(exported.contains("script-src 'unsafe-inline'"));
    assert!(!exported.contains("script-src 'unsafe-inline' aiden-genui:"));
    assert!(exported.contains("sandbox=\"allow-scripts\""));
    assert!(exported.contains("srcdoc=\""));
    assert!(exported.contains(GENERATIVE_UI_EXPORT_HOST_CSP));
    assert!(!re("frame-src [^;]*https").is_match(GENERATIVE_UI_EXPORT_HOST_CSP));
}

/// ts: export srcdoc preserves HTML entities for the guest parser
#[test]
fn export_srcdoc_preserves_html_entities_for_the_guest_parser() {
    let exported = generative_ui_export_document(
        r#"<p data-label="&quot;">&amp;</p>"#,
        TITLE,
        &libraries(&[
            ("chart.js", "window.Chart = '&quot;';"),
            ("plotly.js", "window.Plotly = {};"),
            ("katex.js", "window.katex = {};"),
            ("katex.css", "body::before { content: '&quot;'; }"),
        ]),
        None,
    )
    .expect("export");
    assert!(exported.contains("&amp;quot;"));
    assert!(exported.contains("&amp;amp;"));
}

/// ts: golden chart fixture is admitted and wrapped without a network hint
#[test]
fn golden_chart_fixture_is_admitted_and_wrapped_without_a_network_hint() {
    let fixture = r#"<canvas id="c"></canvas>
<script>
const ctx = document.getElementById("c");
new Chart(ctx, { type: "line", data: { labels: ["A", "B"], datasets: [{ data: [1, 2] }] } });
</script>"#;
    assert!(admitted(fixture));
    let document = wrap(fixture, "Line chart").expect("wrap");
    assert!(document.contains("new Chart"));
    assert!(!re("https?://").is_match(&document));
    assert!(document.contains("connect-src 'none'"));
}

/// ts: sandbox contract keeps guest scripts unique-origin and network-denied
#[test]
fn sandbox_contract_keeps_guest_scripts_unique_origin_and_network_denied() {
    assert_eq!(GENERATIVE_UI_IFRAME_SANDBOX, "allow-scripts");
    assert!(!re("allow-same-origin|allow-popups|allow-forms|allow-downloads").is_match(GENERATIVE_UI_IFRAME_SANDBOX));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("connect-src 'none'"));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("frame-src 'none'"));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("form-action 'none'"));
    let wrapped = wrap("<p>x</p><script>void 0</script>", TITLE).expect("wrap");
    assert!(!wrapped.contains("window.parent.document"));
    assert!(GENERATIVE_UI_GUEST_CSP.contains("webrtc 'block'"));
    // `aiden-genui:(?!\/\/)`: every scheme mention is a host-library URL.
    assert_eq!(
        GENERATIVE_UI_GUEST_CSP.matches("aiden-genui:").count(),
        GENERATIVE_UI_GUEST_CSP.matches("aiden-genui://").count()
    );
}

/// ts: golden interactive control fixture is admitted without a network hint
#[test]
fn golden_interactive_control_fixture_is_admitted_without_a_network_hint() {
    let fixture = r#"<button type="button" id="n">0</button>
<script>
document.getElementById("n").addEventListener("click", (event) => {
  const button = event.currentTarget;
  button.textContent = String(Number(button.textContent) + 1);
});
</script>"#;
    assert!(admitted(fixture));
    let document = wrap(fixture, "Counter").expect("wrap");
    assert!(document.contains(r#"addEventListener("click""#));
    assert!(!re("https?://").is_match(&document));
}

/// ts: wrapper emits sanitized vars, the kit stylesheet, and a transparent inline canvas
#[test]
fn wrapper_emits_sanitized_vars_the_kit_stylesheet_and_a_transparent_inline_canvas() {
    let theme = r##"{"colorScheme": "dark", "canvas": "#111111", "foreground": "#eeeeee", "secondary": "#999999", "accent": "#3388ff",
        "vars": {"--chart-1": "#83d8ff", "--text-primary": "red;}"}}"##;
    let doc = wrap_themed("<p>x</p>", "T", theme, &GenerativeUiWrapOptions { inline: true, ..Default::default() })
        .expect("wrap");
    assert!(doc.contains("--chart-1: #83d8ff;"));
    assert!(!doc.contains("red;}"));
    assert!(doc.contains(r#"href="aiden-genui://aiden-ui.css""#));
    assert!(re(r"html, body \{[^}]*background: transparent").is_match(&doc));
    // Standalone pages (export) keep a solid canvas.
    let standalone = wrap_themed("<p>x</p>", "T", theme, &GenerativeUiWrapOptions::default()).expect("wrap");
    assert!(re(r"html, body \{[^}]*background: var\(--artifact-canvas\)").is_match(&standalone));
}

/// ts: the draft document head is open-ended and only its nonce'd bridge may run
#[test]
fn the_draft_document_head_is_open_ended_and_only_its_nonced_bridge_may_run() {
    let nonce = "abcdefghijklmnop0123==";
    let head = generative_ui_draft_document_head("Draft", None, nonce).expect("head");
    assert!(head.contains(&format!(r#"<script nonce="{nonce}">"#)));
    assert!(re(r"<body>\s*$").is_match(&head));
    assert!(!head.contains("</body>"));
    let meta = re(r#"http-equiv="Content-Security-Policy" content="([^"]+)""#)
        .captures(&head)
        .and_then(|captures| captures.get(1))
        .map_or("", |m| m.as_str());
    assert!(meta.contains(&format!("script-src 'nonce-{nonce}'")));
    assert!(!re("script-src[^;]*").find(meta).map_or("", |m| m.as_str()).contains("unsafe-inline"));
    let error = generative_ui_draft_document_head("Draft", None, "\" onload=\"x").expect_err("bad nonce");
    assert!(error.contains("nonce"));
}

/// ts: documents without a renderer theme still carry Aiden's default token kit
#[test]
fn documents_without_a_renderer_theme_still_carry_aidens_default_token_kit() {
    let docs = [
        wrap("<p>x</p>", "T").expect("wrap"),
        generative_ui_export_document(
            "<p>x</p>",
            "T",
            &libraries(&[
                ("chart.js", "window.Chart = 1;"),
                ("plotly.js", "1"),
                ("katex.js", "1"),
                ("katex.css", "b{}"),
            ]),
            None,
        )
        .expect("export"),
    ];
    for doc in &docs {
        for name in ["--chart-1", "--chart-8", "--status-green-surface", "--surface-well", "--text-primary"] {
            assert!(re(&format!("{name}: [^;]+;")).is_match(doc), "{name}");
        }
    }
    // Renderer-supplied values win over the defaults.
    let themed = wrap_themed(
        "<p>x</p>",
        "T",
        r##"{"colorScheme": "dark", "canvas": "#111111", "foreground": "#eeeeee", "secondary": "#999999", "accent": "#3388ff", "vars": {"--chart-1": "#83d8ff"}}"##,
        &GenerativeUiWrapOptions::default(),
    )
    .expect("wrap");
    assert_eq!(themed.matches("--chart-1: ").count(), 1);
    assert!(themed.contains("--chart-1: #83d8ff;"));
}

/// ts: legacy four-color theme callers still render
#[test]
fn legacy_four_color_theme_callers_still_render() {
    let doc = wrap_themed(
        "<p>x</p>",
        "T",
        r##"{"colorScheme": "light", "canvas": "#ffffff", "foreground": "#000000", "secondary": "#666666", "accent": "#0b7de5"}"##,
        &GenerativeUiWrapOptions::default(),
    )
    .expect("wrap");
    assert!(doc.contains("--artifact-accent: #0b7de5;"));
    assert!(doc.contains("<p>x</p>"));
}

/// ts: legacy four-color themes derive their semantic foreground and series from the caller colors
#[test]
fn legacy_four_color_themes_derive_their_semantic_foreground_and_series_from_the_caller_colors() {
    let legacy_dark = r##"{"colorScheme": "dark", "canvas": "#101010", "foreground": "#fafafa", "secondary": "#a0a0a0", "accent": "#3399ff"}"##;
    let vars = parse_generative_ui_theme(Some(&aiden_json::parse(legacy_dark).expect("json"))).vars;
    assert_eq!(vars.get("--text-primary").map(String::as_str), Some("#fafafa"));
    assert_eq!(vars.get("--focus-ring").map(String::as_str), Some("#fafafa"));
    assert_eq!(vars.get("--text-secondary").map(String::as_str), Some("#a0a0a0"));
    assert_eq!(vars.get("--accent").map(String::as_str), Some("#3399ff"));
    // Caller-supplied explicit vars stay authoritative over the derived defaults.
    let explicit_theme = r##"{"colorScheme": "dark", "canvas": "#101010", "foreground": "#fafafa", "secondary": "#a0a0a0", "accent": "#3399ff", "vars": {"--text-primary": "#123456"}}"##;
    let explicit = parse_generative_ui_theme(Some(&aiden_json::parse(explicit_theme).expect("json"))).vars;
    assert_eq!(explicit.get("--text-primary").map(String::as_str), Some("#123456"));
    assert_eq!(explicit.get("--text-secondary").map(String::as_str), Some("#a0a0a0"));
    // Without a caller theme the light defaults are unchanged.
    let none = wrap("<p>x</p>", "T").expect("wrap");
    let default_primary = GENERATIVE_UI_DEFAULT_THEME_VARS
        .iter()
        .find(|(name, _)| *name == "--text-primary")
        .map(|(_, value)| *value)
        .expect("default --text-primary");
    assert!(none.contains(&format!("--text-primary: {default_primary};")));
}

/// ts: export inlines the generated Aiden kit without a caller-supplied copy
#[test]
fn export_inlines_the_generated_aiden_kit_without_a_caller_supplied_copy() {
    let exported =
        generative_ui_export_document("<p class=\"aiden-card\">n</p>", TITLE, &host_libraries(), None).expect("export");
    assert!(!exported.contains("aiden-genui://"));
    assert!(exported.contains(".aiden-card"));
}

/// ts: export refuses to silently drop missing host libraries
#[test]
fn export_refuses_to_silently_drop_missing_host_libraries() {
    let error =
        generative_ui_export_document("<p>n</p>", TITLE, &libraries(&[("chart.js", "window.Chart = 1;")]), None)
            .expect_err("missing libraries");
    assert!(error.contains("missing host library"));
}

// Not ported (see the port report): "parent CSP lists only self frames so
// arbitrary https frames stay denied", "iframe preview uses aiden-genui
// protocol src, not inherited srcdoc", "artifact chrome promotes one
// interactive iframe into the modal top layer" and "per-artifact HTML export
// is gated on unresolved GUI recovery" read Electron/renderer source files.

// Rust-only checks kept from before the full port (no TS counterpart).

#[test]
fn streaming_draft_check_admits_safe_chunks_and_refuses_javascript_url() {
    let mut check = GenerativeUiDraftCheck::new();
    let chunk1 = check.append("<p>Chart</p>").expect("safe chunk");
    assert_eq!(chunk1, "<p>Chart</p>");
    let refused = check.append("<a href=\"javascript:alert(1)\">x</a>");
    assert!(refused.is_none(), "javascript: URL must be refused");
    assert!(is_generative_ui_draft_acceptable("<p>Safe</p>"));
    assert!(!is_generative_ui_draft_acceptable("<iframe src=\"https://evil.test\"></iframe>"));
}

#[test]
fn parse_generative_ui_theme_sanitizes_colors_and_custom_vars() {
    let raw = aiden_json::parse(
        r##"{
            "colorScheme": "dark",
            "canvas": "#112233",
            "foreground": "#aabbcc",
            "secondary": "not-a-color",
            "accent": "#00ff88",
            "vars": {
                "--accent": "#123456",
                "--evil": "url(https://evil.test)"
            }
        }"##,
    )
    .expect("json");
    let tokens = parse_generative_ui_theme(Some(&raw));
    assert_eq!(tokens.color_scheme, "dark");
    assert_eq!(tokens.canvas, "#112233");
    assert_eq!(tokens.foreground, "#aabbcc");
    assert_eq!(tokens.accent, "#00ff88");
    assert_eq!(tokens.vars.get("--accent").map(String::as_str), Some("#123456"));
    assert!(!tokens.vars.contains_key("--evil"));
}

#[test]
fn draft_document_head_and_export_document_are_self_contained() {
    let head = generative_ui_draft_document_head(TITLE, Some(&GenerativeUiThemeTokens::default()), "abcdefghijklmnop")
        .expect("draft head");
    assert!(head.contains("nonce=\"abcdefghijklmnop\""));
    assert!(head.contains(TITLE));

    let mut libs = IndexMap::new();
    for lib in aiden_genui_core::generative_ui::GENERATIVE_UI_HOST_LIBS {
        libs.insert(lib.to_owned(), format!("/* stub {lib} */"));
    }
    let exported =
        generative_ui_export_document("<p>Saved visual</p>", TITLE, &libs, Some(&GenerativeUiThemeTokens::default()))
            .expect("export");
    assert!(exported.contains("Saved visual"));
    assert!(exported.contains("sandbox=\"allow-scripts\""));
}

//! port-of: main/services/web-page-text.test.ts

use aiden_web::page_text::{WebPageText, html_to_page_text, plain_page_text};

/// ts: HTML becomes one line per block, keeping each value next to its label
#[test]
fn html_becomes_one_line_per_block_keeping_each_value_next_to_its_label() {
    let page = html_to_page_text(
        r#"<!doctype html>
    <html><head><title> Acme   Pricing </title><style>.x{}</style><script>var key = "x";</script></head>
    <body>
      <nav><a href="/">Home</a> <a href="/docs">Docs</a></nav>
      <main>
        <h1>Pricing</h1>
        <p>Choose a <a href="https://acme.example/plans?ref=1">plan</a> that fits.</p>
        <section><h3>Pro</h3><div>$20</div><div>/month, billed monthly</div>
          <ul><li><p>Unlimited projects</p></li><li>14-day <b>free</b> trial</li></ul>
        </section>
        <table><tr><th>Plan</th><th>Price</th></tr><tr><td>Team</td><td><p>$1,299</p><p>/ year</p></td></tr></table>
        <pre>line one
  line two</pre>
        <p hidden>hidden text</p><div style="display: none">also hidden</div><span aria-hidden="true">icon</span>
        <p>first<br>second</p>
      </main>
      <footer>© Acme</footer>
    </body></html>"#,
    );
    assert_eq!(page.title, "Acme Pricing");
    assert_eq!(
        page.text,
        [
            "# Pricing",
            "Choose a plan that fits.",
            "",
            "### Pro",
            "$20",
            "/month, billed monthly",
            "- Unlimited projects",
            "- 14-day free trial",
            "Plan | Price",
            "Team | $1,299 / year",
            "line one",
            "  line two",
            "first",
            "second",
        ]
        .join("\n")
    );
}

/// ts: a deeply nested page does not overflow the stack
#[test]
fn a_deeply_nested_page_does_not_overflow_the_stack() {
    let depth = 20_000;
    let page = html_to_page_text(&format!("{}deep value{}", "<div>".repeat(depth), "</div>".repeat(depth)));
    assert_eq!(page.text, "deep value");
}

/// ts: plain text bodies keep their lines
#[test]
fn plain_text_bodies_keep_their_lines() {
    assert_eq!(plain_page_text("a\r\nb\rc\n\n"), WebPageText { title: String::new(), text: "a\nb\nc".to_owned() });
}

import { useState } from "react";
import { faqItems, SITE_UPDATED, formatDate } from "../content";

export function FAQSection() {
  const [openItems, setOpenItems] = useState<ReadonlySet<number>>(() => new Set());

  const toggle = (index: number) => {
    setOpenItems((prev) => {
      const next = new Set(prev);
      if (next.has(index)) {
        next.delete(index);
      } else {
        next.add(index);
      }
      return next;
    });
  };

  return (
    <section className="section faq" id="faq" aria-labelledby="faq-title">
      <h2 id="faq-title">Questions, answered plainly.</h2>
      <div className="faq-list">
        {faqItems.map((item, index) => {
          const isOpen = openItems.has(index);
          const panelId = `faq-panel-${index}`;
          const triggerId = `faq-trigger-${index}`;

          return (
            <article key={item.question} className="faq-item" data-open={isOpen ? "true" : "false"}>
              <h3>
                <button
                  id={triggerId}
                  type="button"
                  className="faq-trigger"
                  aria-expanded={isOpen}
                  aria-controls={panelId}
                  onClick={() => toggle(index)}
                >
                  <span>{item.question}</span>
                </button>
              </h3>
              <div
                id={panelId}
                aria-labelledby={triggerId}
                className="faq-panel"
                data-open={isOpen ? "true" : "false"}
                inert={!isOpen ? true : undefined}
              >
                <div className="faq-panel-inner">
                  <p>{item.answer}</p>
                </div>
              </div>
            </article>
          );
        })}
      </div>
      <p className="freshness-note">
        Product information last updated: {formatDate(SITE_UPDATED)}.
      </p>
    </section>
  );
}

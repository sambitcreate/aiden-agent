import "./tokens.css";

/** The /tokens route (design mode v2 Phase 5a, S267): a div, not main, so pricing.css's main rule never applies. */
export function Tokens() {
  return (
    <div id="tokens-root">
      <h1 id="tokens-title">Tokens</h1>
      <div className="card">On the scale</div>
      <div className="odd">Off the scale</div>
    </div>
  );
}

// Reference story: two fenced code blocks in one reply (golden `code-blocks`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const content =
  "The server starts here:\n\n```ts\nimport { serve } from \"./serve.js\";\n\nconst port = Number(process.env.PORT ?? 8080);\nawait serve({ port });\n```\n\nAnd the Rust side:\n\n```rust\nfn main() {\n    println!(\"aiden\");\n}\n```\n";

export default function Story() {
  return <Transcript messages={[prompt("Show the server entry point."), { id: "assistant-1", role: "assistant", content, createdAt: 2 }]} />;
}

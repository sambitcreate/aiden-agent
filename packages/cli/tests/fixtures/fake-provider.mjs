// A local OpenAI-compatible provider that answers from a script, shared by the turn suites.
import { createServer } from "node:http";

export const chunk = (delta, finish = null) =>
  `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`;
export const usage = `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 } })}\n\n`;

/** One scripted step per provider request; an unscripted request answers "Done". */
export const reply =
  (text, finish = "stop") =>
  (response) => {
    response.write(chunk({ role: "assistant", content: text }));
    response.write(chunk({}, finish));
    response.write(usage);
    response.end("data: [DONE]\n\n");
  };
/** One assistant message that calls each `[name, args]` in order, as a tool batch. */
export const callTools = (calls) => (response) => {
  response.write(
    chunk({
      role: "assistant",
      tool_calls: calls.map(([name, args], index) => ({
        index,
        id: `call_${index + 1}`,
        type: "function",
        function: { name, arguments: JSON.stringify(args) },
      })),
    }),
  );
  response.write(chunk({}, "tool_calls"));
  response.write(usage);
  response.end("data: [DONE]\n\n");
};
export const callTool = (name, args) => callTools([[name, args]]);
/** Streams a first delta and then stays open, as a slow provider does. */
export const hangAfter = (text) => (response) => {
  response.write(chunk({ role: "assistant", content: text }));
};
/** A refusal the session does not retry. */
export const reject = (response) => {
  response.writeHead(400, { "content-type": "application/json" });
  response.end(JSON.stringify({ error: { message: "Rejected" } }));
};

/** The scripted server. `steps` are consumed one per request; `requests` and `headers` record each one. */
export async function startFakeProvider(t) {
  const steps = [],
    requests = [],
    headers = [],
    waiters = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const part of request) body += part;
    requests.push(JSON.parse(body));
    headers.push(request.headers);
    for (const waiter of waiters.filter((entry) => requests.length >= entry.count)) {
      waiters.splice(waiters.indexOf(waiter), 1);
      waiter.resolve();
    }
    const step = steps.shift() ?? reply("Done");
    if (step !== reject) response.writeHead(200, { "content-type": "text/event-stream" });
    step(response);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  return {
    baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
    steps,
    requests,
    headers,
    /** Resolves once the server has received `count` requests. */
    requestCount: (count) =>
      new Promise((resolve) => {
        if (requests.length >= count) resolve();
        else waiters.push({ count, resolve });
      }),
  };
}

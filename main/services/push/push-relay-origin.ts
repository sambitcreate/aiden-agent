// Fixed origin of Aiden's stateless mobile push relay Worker.
//
// Set this constant to the deployed HTTPS origin (e.g. "https://push.aiden.example")
// once the owner deploys `services/push-relay/`. While empty, `createPushSender`
// makes no network requests and reports `"dropped"`. Tests always inject an origin.
export const AIDEN_PUSH_RELAY_ORIGIN = "";

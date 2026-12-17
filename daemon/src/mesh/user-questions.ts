import type { QuestionAnswer, QuestionRequest, RequestResponse } from "../protocol/generated/types.js";
import type { ToolDef } from "./tools.js";
import { RpcError } from "../protocol/rpc.js";
import { GIST_SCHEMA } from "./gist.js";

export const QUESTION_SERVER_NAME = "hird_questions";
export const ASK_USER_QUESTIONS = "ask_user_questions";
// Codex has no unlimited setting. Verified on 0.172.0 with a per-thread MCP server.
export const QUESTION_TIMEOUT_SECS = Number.MAX_SAFE_INTEGER;
export const QUESTION_INSTRUCTIONS = [
  "When you need the user's input to proceed, call a question tool so the user can answer in HIRD, and wait for the answer.",
  `In Codex Default mode, call \`mcp__${QUESTION_SERVER_NAME}__${ASK_USER_QUESTIONS}\` (${ASK_USER_QUESTIONS} on the ${QUESTION_SERVER_NAME} MCP server). If the tool is deferred, look it up by name using tool discovery first.`,
  "In Codex Plan mode, use the native `request_user_input` tool.",
].join("\n");

export const QUESTION_TOOL: ToolDef = {
  name: ASK_USER_QUESTIONS,
  description: "In Codex Default mode, show the user 1–4 questions in HIRD and wait for their answers. Give each question 2–4 options. The user can always enter a free-text Other answer. Optionally pass the gist of this turn, as post_update takes it. In Plan mode, use request_user_input.",
  inputSchema: {
    type: "object",
    required: ["questions"],
    additionalProperties: false,
    properties: {
      questions: {
        type: "array", minItems: 1, maxItems: 4,
        items: {
          type: "object",
          required: ["question", "header", "options", "multiSelect"],
          additionalProperties: false,
          properties: {
            question: { type: "string", description: "The question to show the user." },
            header: { type: "string", maxLength: 12, description: "A short label for this question." },
            options: {
              type: "array", minItems: 2, maxItems: 4,
              description: "Choices excluding Other, which HIRD adds automatically.",
              items: {
                type: "object", required: ["label", "description"], additionalProperties: false,
                properties: {
                  label: { type: "string" },
                  description: { type: "string" },
                },
              },
            },
            multiSelect: { type: "boolean", description: "Allow several selections." },
          },
        },
      },
      gist: { ...GIST_SCHEMA, description: "Optional gist of this turn for the user's Updates screen, as post_update takes it." },
    },
  },
};

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function nonempty(value: unknown, field: string): string {
  if (typeof value !== "string" || !value.trim()) {
    throw new RpcError("invalid_params", `${field} must be a nonempty string.`);
  }
  return value.trim();
}

export function parseQuestions(value: unknown): QuestionRequest {
  if (!Array.isArray(value) || value.length < 1 || value.length > 4) {
    throw new RpcError("invalid_params", "Provide between 1 and 4 questions.");
  }
  const questions = value.map((raw, index) => {
    const { question, header, options, multiSelect } = object(raw);
    if (!Array.isArray(options) || options.length < 2 || options.length > 4 || typeof multiSelect !== "boolean") {
      throw new RpcError("invalid_params", `Question ${index + 1} needs 2–4 options and a boolean multiSelect.`);
    }
    const choices = options.map(rawChoice => {
      const { label, description } = object(rawChoice);
      return { label: nonempty(label, "Option label"), description: nonempty(description, "Option description") };
    });
    if (choices.some(choice => choice.label.toLowerCase() === "other")
        || new Set(choices.map(choice => choice.label)).size !== choices.length) {
      throw new RpcError("invalid_params", "Use distinct option labels. HIRD adds Other.");
    }
    const chip = nonempty(header, "Header");
    if ([...chip].length > 12) throw new RpcError("invalid_params", "Headers can have up to 12 characters.");
    return {
      id: `q${index + 1}`, text: nonempty(question, "Question"), header: chip,
      options: choices, multiSelect, allowOther: true, secret: false,
    };
  });
  if (new Set(questions.map(q => q.text)).size !== questions.length) {
    throw new RpcError("invalid_params", "Use distinct question texts so each answer has its own key.");
  }
  return { questions };
}

/** Validate the same labels and selection limits the user sees on the question card. */
export function validateQuestionAnswers(request: QuestionRequest, response: RequestResponse): RequestResponse {
  const supplied = response.requestKind === "question" ? object(response.answers) : {};
  const answers: Record<string, QuestionAnswer> = {};
  for (const question of request.questions) {
    const { selected = [], other } = object(supplied[question.id]);
    if (!Array.isArray(selected) || selected.some(label => !question.options?.some(o => o.label === label))
        || new Set(selected).size !== selected.length
        || (other !== undefined && other !== null && typeof other !== "string")) {
      throw new RpcError("invalid_params", `Invalid answer for ${question.header}.`);
    }
    const freeText = typeof other === "string" && other.trim() ? other : null;
    if ((!selected.length && !freeText) || (!question.multiSelect && selected.length > 1)) {
      throw new RpcError("invalid_params", `Choose ${question.multiSelect ? "at least one answer" : "one answer"} for ${question.header}.`);
    }
    // A single-choice card can retain its previous radio selection when the user types Other.
    answers[question.id] = { selected: !question.multiSelect && freeText ? [] : selected, ...(freeText ? { other: freeText } : {}) };
  }
  return { requestKind: "question", answers };
}

export function answersByQuestion(request: QuestionRequest, response: RequestResponse): Record<string, string> {
  const answers = response.requestKind === "question" ? response.answers : {};
  return Object.fromEntries(request.questions.map(q => {
    const answer = answers[q.id];
    return [q.text, [...(answer?.selected ?? []), ...(answer?.other ? [answer.other] : [])].join(", ")];
  }));
}

"""Gemini Decisions v1beta. One shared multimodal observation per batch."""

import json
from time import perf_counter

from ..providers._http import client
from .structured import answers, levels, validate


def question(q):
    item = {"type": "noul" if q.kind == "predicate" else q.kind, "instructions": q.instructions}
    if q.kind == "choice":
        item["criteria"] = {option: option for option in q.options}
    elif q.kind == "score":
        item["criteria"] = levels(q)
    return item


class GeminiDecisions:
    def __init__(self, model, config):
        self.model = model or "gemini-decision-1"
        self.name = f"gemini-decisions:{self.model}"
        self.url = config.base_url("gemini")
        self.key = config.api_key("gemini")

    async def decide(self, questions, *, text="", images=(), state=None):
        if not questions:
            return []
        validate(questions)
        if not self.key:
            raise ValueError("Gemini Decisions requires GEMINI_API_KEY or GOOGLE_API_KEY")
        start = perf_counter()
        parts = [{"type": "text", "text": text}] if text else []
        if state is not None:
            parts.append({"type": "text", "text": json.dumps(state, allow_nan=False)})
        parts.extend({"type": "image", "mime_type": f.mime, "data": f.b64()} for f in images)
        if not parts:
            raise ValueError("Missing decision input")
        specs = {q.name: question(q) for q in questions}
        response = await client(self.url).post(
            f"{self.url}/decisions",
            headers={"x-goog-api-key": self.key},
            json={"model": self.model, "input": text if text and len(parts) == 1 else parts,
                  "questions": specs},
            timeout=30.0,
        )
        response.raise_for_status()
        payload = response.json()
        raw = payload.get("answers") if isinstance(payload, dict) else None
        if not isinstance(raw, dict) or raw.keys() != specs.keys():
            raise ValueError("Incomplete decision answers")
        rows = []
        for q in questions:
            row = raw[q.name]
            if not isinstance(row, dict) or row.get("type") != specs[q.name]["type"]:
                raise ValueError("Unexpected decision type")
            mapped = dict(row, name=q.name, type=q.kind)
            if q.kind == "predicate":
                mapped["probability"] = row.get("noul")
            rows.append(mapped)
        return answers(questions, rows, self.name, start)


def create(model, config):
    return GeminiDecisions(model, config)

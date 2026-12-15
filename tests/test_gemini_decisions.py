import asyncio
import json

import httpx
import pytest

from freefall.cli import _key_vendor
from freefall.decide import get_decider
from freefall.decide.base import Frame, risk, step_done, target


@pytest.fixture
def adapter(monkeypatch):
    monkeypatch.setenv("GEMINI_API_KEY", "fixture")
    monkeypatch.delenv("FREEFALL_GEMINI_BASE_URL", raising=False)
    return get_decider("gemini-decisions")


def test_multimodal(adapter, monkeypatch):
    assert _key_vendor("gemini-decisions:gemini-decision-1") == "gemini"

    async def send(self, req, **kwargs):
        assert str(req.url) == "https://generativelanguage.googleapis.com/v1beta/decisions"
        assert req.headers["x-goog-api-key"] == "fixture"
        data = json.loads(req.content)
        assert data["model"] == "gemini-decision-1"
        assert data["input"] == [
            {"type": "text", "text": "inspect"},
            {"type": "text", "text": '{"step": 3}'},
            {"type": "image", "mime_type": "image/jpeg", "data": "YQ=="},
            {"type": "image", "mime_type": "image/jpeg", "data": "Yg=="},
        ]
        q = data["questions"]
        assert q["step_done"]["type"] == "noul"
        assert len(q["risk"]["criteria"]) == 5
        assert set(q["target"]["criteria"]) == {"a", "b"}
        return httpx.Response(200, request=req, json={"answers": {
            "risk": {"type": "score", "score": 1.5},
            "target": {"type": "choice", "choice": "b", "confidence": .8,
                       "probabilities": {"a": .2, "b": .8}},
            "step_done": {"type": "noul", "noul": .98},
        }})

    monkeypatch.setattr(httpx.AsyncClient, "send", send)
    done, pick, score = asyncio.run(adapter.decide(
        [step_done(), target(["a", "b"]), risk()], text="inspect", state={"step": 3},
        images=[Frame(b"a", 1, 1, 0), Frame(b"b", 1, 1, 1)]))
    assert done.probability == .98 and pick.choice == "b" and pick.confidence == .8
    assert score.score == 1.5 and score.backend == adapter.name


@pytest.mark.parametrize("reply", [{}, {"answers": []}, {"answers": {}},
    {"answers": {"step_done": {"type": "noul", "noul": 2}}},
    {"answers": {"step_done": {"type": "choice", "choice": "yes"}}}])
def test_bad_answer(adapter, monkeypatch, reply):
    async def send(self, req, **kwargs):
        assert json.loads(req.content)["input"] == "check"
        return httpx.Response(200, request=req, json=reply)
    monkeypatch.setattr(httpx.AsyncClient, "send", send)
    with pytest.raises(ValueError):
        asyncio.run(adapter.decide([step_done()], text="check"))


def test_local_validation(adapter):
    assert asyncio.run(adapter.decide([])) == []
    for questions in [[risk(11)], [step_done(), step_done()], [target(["a", "a"])]]:
        with pytest.raises(ValueError):
            asyncio.run(adapter.decide(questions, text="check"))


def test_key_missing_before_network(monkeypatch):
    for env in ["GOOGLE_API_KEY", "GEMINI_API_KEY"]:
        monkeypatch.delenv(env, raising=False)
    with pytest.raises(ValueError, match="API_KEY"):
        asyncio.run(get_decider("gemini-decisions").decide([risk()], text="test"))


def test_google_key_and_http_failure(monkeypatch):
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)
    monkeypatch.setenv("GOOGLE_API_KEY", "fixture")
    monkeypatch.setenv("FREEFALL_GEMINI_BASE_URL", "http://127.0.0.1:9988/v1beta/")
    async def send(self, req, **kwargs):
        assert str(req.url) == "http://127.0.0.1:9988/v1beta/decisions"
        assert req.headers["x-goog-api-key"] == "fixture"
        assert json.loads(req.content)["model"] == "custom"
        return httpx.Response(429, request=req)
    monkeypatch.setattr(httpx.AsyncClient, "send", send)
    with pytest.raises(httpx.HTTPStatusError):
        asyncio.run(get_decider("gemini-decisions:custom").decide([risk()], state={}))


def test_opt_in_synthetic_jpeg():
    import io
    import os
    from PIL import Image
    if os.getenv("FREEFALL_TEST_GEMINI_DECISIONS") != "1":
        pytest.skip("set FREEFALL_TEST_GEMINI_DECISIONS=1 for a billable Gemini request")
    data = io.BytesIO()
    Image.new("RGB", (128, 128), "red").save(data, format="JPEG")
    result = asyncio.run(get_decider("gemini-decisions").decide(
        [step_done(), target(["red", "green"]), risk()],
        text="Expected effect: the whole screen is red. Which color is this?",
        images=[Frame(data.getvalue(), 128, 128, 0)]))
    assert result[1].choice == "red"

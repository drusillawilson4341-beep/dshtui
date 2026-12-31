# /// script
# dependencies = ["pexpect>=4.9", "pyte>=0.8", "zstandard>=0.23", "wcwidth"]
# ///
"""Run with uv run tests/terminal.py after cargo build --release (Unix)."""
import json
import os
import tempfile
import time
from pathlib import Path

import pexpect
import pyte
import zstandard
from wcwidth import wcswidth

BINARY = Path(__file__).resolve().parents[1] / "target" / os.getenv("DSHTUI_TEST_PROFILE", "release") / "dshtui"
SESSION = "session-abcdef01-0000-0000-0000-000000000001"
MOCK = '''#!/usr/bin/env python3
import sys, os, json, time
data = sys.stdin.read()
with open(os.environ["RECORD"], "a") as out:
    print(json.dumps([os.getcwd(), sys.argv[1:], data]), file=out)
def emit(**fields):
    print(json.dumps(fields), flush=True)
if data == "quota":
    emit(type="final", text="", reason={"kind": "error", "error": {
        "code": "QUOTA", "status": 402, "message": "Insufficient Balance"}})
    sys.exit(1)
if data == "fail":
    emit(type="error", message="adoption failed")
    sys.exit(1)
emit(type="session", sessionId=os.environ["SESSION"])
if data == "tools":
    emit(type="tool_call", tool="job_output", callId="a")
    emit(type="tool_result", callId="a", status="error", result="Error: unknown job old",
         error={"code":"JOB_NOT_FOUND"})
    emit(type="tool_call", tool="bash", callId="b")
    emit(type="tool_result", callId="b", status="error", result="approval unavailable",
         error={"code":"SANDBOX_ESCALATION_UNAVAILABLE"})
    emit(type="tool_call", tool="job_list", callId="c")
    time.sleep(0.65)
    emit(type="tool_result", callId="c", status="completed", result="[]")
    emit(type="final", reason={"kind":"completed"}, text="continued successfully")
    sys.exit(0)
if data == "exit_after_tool":
    emit(type="tool_result", status="error", result="job unavailable", error={"code":"JOB_NOT_FOUND"})
    sys.exit(1)
emit(type="text", text="partial")
if data == "wait":
    time.sleep(10)
emit(type="final", text="answer line 1\\nanswer line 2")
'''
MOCK_MMM = r'''#!/usr/bin/env python3
import sys
heading, _, body = sys.stdin.read().partition("\n")
if heading == "# Fail":
    sys.exit(2)
print("\x1b[1;35mMMM::" + heading.removeprefix("# ") + "\x1b[0m")
print(body)
'''


def seed(root, cwd, sid, title):
    directory = root / "sessions" / "example" / sid
    directory.mkdir(parents=True)
    events = [
        dict(type="session", version=4, cwd=str(cwd)),
        dict(type="user/message", data=dict(content=[dict(type="text", text=title)])),
        dict(type="assistant/message", data=dict(message=dict(
            content=[dict(type="text", text="previous answer")]))),
        dict(type="job/settled", data=dict(jobId="old", status="killed", cause="teardown")),
    ]
    raw = "".join(json.dumps(e) + "\n" for e in events).encode()
    (directory / "session.v4.jsonl.zstd").write_bytes(zstandard.ZstdCompressor().compress(raw))


def exercise(root):
    other = root / "other"
    other.mkdir()
    document = other / "项目 说明.md"
    document.write_text("# 中文标题\n\n原始正文\n", encoding="utf-8")
    seed(root, other, SESSION, "测试恢复项目")
    # Keep the target beyond both old limits (50 in picker, 200 by ID).
    for i in range(201):
        seed(root, root, f"session-old-{i}", f"extra {i}")
    seed(root, root / "missing", "session-gone", "gone")
    seed(root, root, "session-abcdef02", "local example")
    record = root / "record"
    for name, script in [("dsh", MOCK), ("dsho", "#!/bin/sh\necho '{}'\n"), ("mmm", MOCK_MMM)]:
        (root / name).write_text(script)
        (root / name).chmod(0o700)
    env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", DSH_HOME=str(root),
               RECORD=str(record), SESSION=SESSION, TERM="xterm-256color")
    screen = pyte.Screen(104, 26)
    stream = pyte.Stream(screen)
    child = pexpect.spawn(str(BINARY), cwd=str(root), env=env,
                          dimensions=(26, 104), encoding="utf-8")

    def snapshot():
        # pyte can leave an empty continuation cell after overwriting CJK text
        # with a narrow glyph. Treat an orphaned continuation as a space.
        rows = []
        for y in range(screen.lines):
            row = screen.buffer[y]
            rows.append("".join(
                row[x].data or ("" if x and wcswidth(row[x-1].data) == 2 else " ")
                for x in range(screen.columns)))
        return "\n".join(rows)

    def check(keys, *expected):
        if keys:
            child.send(keys)
        end = time.monotonic() + 4
        while time.monotonic() < end:
            try:
                stream.feed(child.read_nonblocking(65536, timeout=0.10))
            except pexpect.TIMEOUT:
                output = snapshot()
                if all(word in output for word in expected):
                    return output
        raise AssertionError((keys, expected, snapshot()))

    try:
        check("", "开始新会话", "Enter 发送")
        check("直接输入", "直接输入")
        check("\x1b", "任务:")
        check("o", "直接输入", "Enter 发送")
        check("\x15", "开始新会话")
        check("\x0f", "204 / 204", "local example")
        check("\x01", "当前目录", "202 / 204", "local example")
        check("\x01恢复", "测试恢复项目", "1 / 204")
        check("\r", "previous answer", SESSION, str(other), "已停止 1 个后台作业")
        check("/recover\r", "上一进程的作业 ID", "Enter 发送")
        check("\x15", "previous answer")
        # This file only exists in the resumed session's working directory.
        check(f"/mmm {document.name}\r", "mmm", "MMM::中文标题", "原始正文")
        assert "MMM::" not in check("v", "源码", "# 中文标题")
        check("v", "MMM::中文标题")
        document.write_text("# 更新标题\n\n重载正文\n", encoding="utf-8")
        check("r", "MMM::更新标题", "重载正文")
        check("\x1b", "previous answer", SESSION, "Enter 发送")
        check(f"/md {document.name}\r", "MMM::更新标题", "重载正文")
        check("\x1b", "previous answer", SESSION)
        check("/mmm\r", document.name)
        check("说明\r", "MMM::更新标题")
        check("\x1b", document.name)
        check("\x1b", "previous answer", SESSION, "Enter 发送")
        check("/mmm missing.md\r", "无法读取", "previous answer")
        check("测试草稿\x10mmm\r", "最近一条助手回复")
        check("\r", "MMM::previous answer")
        check("\x1b", "最近一条助手回复")
        check("\x1b", "测试草稿", "Enter 发送")
        check("\x15", "Enter 发送")
        document.write_text("# Fail\n\n源码回退", encoding="utf-8")
        check(f'/mmm "{document.name}"\r', "mmm 渲染失败", "# Fail", "源码回退")
        check("\x1b", "Enter 发送")
        document.write_text("# Page\n" + "\n".join(f"row-{n}" for n in range(70)), encoding="utf-8")
        check(f"/md {document.name}\r", "MMM::Page")
        check("G", "row-69")
        check("g", "MMM::Page")
        check("\x1b", "Enter 发送")
        assert not record.exists(), "local Markdown commands submitted a model request"
        check("/resume gone\r", "原工作目录不可用", "previous answer")
        check("草稿\x10", "命令", "/new")
        check("\x1b", "草稿")
        check("\x18n", "新会话")
        check("/resume abcdef\r", "不唯一")
        check("/res\tabcdef01\t", "/resume " + SESSION)
        check("\r", "草稿", "previous answer")
        check("\x15\x1b[200~  第一行\r\n第二行\x1b[201~", "第一行", "第二行")
        assert not record.exists(), "paste submitted the draft"
        output = check("\r", "answer line 1", "answer line 2")
        assert "partial" not in output
        check("fail\r", "adoption failed")
        calls = [json.loads(line) for line in record.read_text().splitlines()]
        assert [c[2] for c in calls] == ["  第一行\n第二行", "fail"], calls
        for cwd, args, _ in calls:
            assert cwd == str(other) and args[args.index("--session-id") + 1] == SESSION
        check("tools\r", "JOB_NOT_FOUND", "SANDBOX_ESCALATION_UNAVAILABLE", "正在运行 job_list")
        out = check("", "continued successfully", "Enter 发送")
        assert "错误: 工具调用失败" not in out
        check("exit_after_tool\r", "dsh 退出")
        check("quota\r", "QUOTA", "API 账户余额不足", "Insufficient Balance")
        check("wait\r", "partial")
        check("next\x03", "已中断", "next")
        check("\x1b", "Ctrl+O", "任务:")
        check("o", "next", SESSION, "已中断")
        check("\x1b[1;5H", "next", "previous answer")
        check("\x1b", "任务:")
        check("n", "新任务")
        check("hello\nworld", "hello", "world")
        check("\r", "answer line 2")
        assert json.loads(record.read_text().splitlines()[-1])[2] == "hello\nworld"
        check("\x1b", "任务:")
        child.send("q")
        child.expect(pexpect.EOF, timeout=3)
    finally:
        child.close(force=True)
    assert child.exitstatus == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp))
    print("dshtui terminal integration passed")

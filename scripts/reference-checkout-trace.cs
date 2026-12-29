using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

// Only the private copy of the reference app inherits this trace. Correlate
// start, command, repository and exit by SID even when Git readers overlap.
public sealed class ReferenceCheckoutTrace
{
    public sealed class Command
    {
        public string Sid, Name, Repository, Error;
        public string[] Args;
        public bool SourceGitAncestor;
        public DateTime StartUtc, ExitUtc;
        public int? Code;

        public bool InRepository(string repo) =>
            string.Equals(Repository, repo, StringComparison.OrdinalIgnoreCase);
    }

    readonly string path;
    long offset;
    readonly Dictionary<string, Command> commands = new();
    public List<Command> Checkouts { get; } = new();

    public ReferenceCheckoutTrace(string path) => this.path = path;

    public void Poll()
    {
        if (!File.Exists(path) && offset == 0) return;
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete);
        if (stream.Length < offset) throw new InvalidDataException("Git trace was truncated");
        if (stream.Length == offset) return;
        stream.Position = offset;
        using var incoming = new MemoryStream();
        stream.CopyTo(incoming);
        byte[] data = incoming.GetBuffer();
        int size = checked((int)incoming.Length), start = 0;
        // Keep incomplete UTF-8 or JSON for the next poll. Git may still be
        // writing, so advancing to EOF would silently discard evidence.
        for (int i = 0; i < size; ++i)
        {
            if (data[i] != '\n') continue;
            if (i > start)
            {
                using var doc = JsonDocument.Parse(new ReadOnlyMemory<byte>(data, start, i - start));
                Accept(doc.RootElement);
            }
            start = i + 1;
        }
        offset += start;
    }

    void Accept(JsonElement ev)
    {
        string kind = ev.GetProperty("event").GetString();
        string sid = ev.GetProperty("sid").GetString();
        if (kind == "start")
        {
            var args = ev.GetProperty("argv").EnumerateArray().Select(x => x.GetString()).ToArray();
            var cmd = new Command { Sid = sid, StartUtc = ev.GetProperty("time").GetDateTime(), Args = args };
            commands.Add(sid, cmd);
            if (args.Contains("checkout"))
            {
                if (args.Length < 4 || args[^3] != "checkout" || args[^2] != "--progress" ||
                    (args[^1] != "A" && args[^1] != "B") || args.Contains("--force"))
                    throw new InvalidDataException("Unexpected checkout argv: " + sid);
                Checkouts.Add(cmd);
            }
            if (args.Contains("reset") || args.Contains("switch") ||
                (args.Contains("stash") && !args.Contains("list")))
                throw new InvalidDataException("Unexpected mutation: " + sid);
            return;
        }
        if (!commands.TryGetValue(sid, out var entry)) return;
        switch (kind)
        {
            case "cmd_ancestry":
                entry.SourceGitAncestor = ev.GetProperty("ancestry").EnumerateArray()
                    .Any(x => string.Equals(x.GetString(), "SourceGit.exe", StringComparison.OrdinalIgnoreCase));
                break;
            case "cmd_name":
                entry.Name = ev.GetProperty("name").GetString();
                break;
            case "def_repo" when ev.TryGetProperty("worktree", out var path):
                entry.Repository = Path.GetFullPath(path.GetString());
                break;
            case "error":
                entry.Error = ev.GetProperty("msg").GetString();
                break;
            case "exit":
                entry.ExitUtc = ev.GetProperty("time").GetDateTime();
                entry.Code = ev.GetProperty("code").GetInt32();
                if (entry.Name == "checkout" && !Checkouts.Contains(entry))
                    throw new InvalidDataException("Unrecognized checkout: " + sid);
                break;
        }
    }

    // RefreshAfterCheckoutBranch schedules all three readers. A stale startup
    // result, a failed query or a query for another worktree cannot satisfy it.
    public Command[] Refresh(string repo, DateTime sinceUtc)
    {
        var found = new Dictionary<string, Command>();
        foreach (var cmd in commands.Values)
        {
            if (cmd.StartUtc < sinceUtc || cmd.Code != 0 || !cmd.InRepository(repo)) continue;
            if ((cmd.Name == "status" && cmd.Args.Contains("--porcelain=v2")) ||
                (cmd.Name == "log" && cmd.Args.Contains("--decorate=full")) ||
                (cmd.Name == "worktree" && cmd.Args.Contains("list") && cmd.Args.Contains("--porcelain")))
                found[cmd.Name] = cmd;
        }
        return found.Count == 3 ? found.Values.ToArray() : Array.Empty<Command>();
    }
}

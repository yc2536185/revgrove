// A private HTTP fixture for generated Git data. No external service,
// user API key, repository paths, AI model or installed model runner.
using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;

public sealed class LocalModelProbe : IDisposable {
    readonly TcpListener listener = new TcpListener(IPAddress.Loopback, 0);
    readonly Thread worker;
    volatile bool stopping;
    public int Port { get; private set; }
    public readonly List<string> Bodies = new List<string>();
    public string Error { get; private set; }
    public LocalModelProbe() {
        listener.Start(3);
        Port = ((IPEndPoint)listener.LocalEndpoint).Port;
        worker = new Thread(Run) { IsBackground = true };
        worker.Start();
    }
    void Run() {
        try {
            while (!stopping) {
                using var client = listener.AcceptTcpClient();
                client.ReceiveTimeout = client.SendTimeout = 7000;
                using var pipe = client.GetStream();
                var header = new StringBuilder();
                int suffix = 0;
                for (int i = 0; i < 16384; i++) {
                    var b = pipe.ReadByte();
                    if (b < 0) throw new EndOfStreamException();
                    header.Append((char)b);
                    suffix = (suffix << 8) | b;
                    if (suffix == 0x0d0a0d0a) break;
                }
                string headers = header.ToString();
                if (!headers.StartsWith("POST /v1/chat/completions HTTP/1.1\r\n", StringComparison.Ordinal)
                    || !headers.Contains("Host: 127.0.0.1:" + Port + "\r\n", StringComparison.OrdinalIgnoreCase)
                    || headers.Contains("Authorization:", StringComparison.OrdinalIgnoreCase)
                    || headers.Contains("Cookie:", StringComparison.OrdinalIgnoreCase))
                    throw new Exception("Unexpected request destination or authentication");
                if (headers.Contains("Expect: 100-continue", StringComparison.OrdinalIgnoreCase))
                    pipe.Write(Encoding.ASCII.GetBytes("HTTP/1.1 100 Continue\r\n\r\n"));
                int length = 0;
                foreach (string line in headers.Split("\r\n"))
                    if (line.StartsWith("Content-Length:", StringComparison.OrdinalIgnoreCase))
                        length = int.Parse(line.Substring(15).Trim());
                if (length <= 0 || length > 196608) throw new Exception("Bad request length");
                byte[] buf = new byte[length];
                int offset = 0;
                while (offset < length) {
                    int read = pipe.Read(buf, offset, length - offset);
                    if (read == 0) throw new EndOfStreamException();
                    offset += read;
                }
                Bodies.Add(new UTF8Encoding(false, true).GetString(buf));
                int n = Bodies.Count;
                string status = n == 2 ? "307 Temporary Redirect\r\nLocation: http://127.0.0.1:" + Port + "/wrong" : "200 OK";
                string result = n == 3
                    ? "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"partial\"},\"finish_reason\":\"length\"}]}"
                    : "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"fix(ui): 测试草稿\\n\\n只使用已确认的输入\"},\"finish_reason\":\"stop\"}]}";
                byte[] body = Encoding.UTF8.GetBytes(result);
                pipe.Write(Encoding.ASCII.GetBytes("HTTP/1.1 " + status + "\r\nContent-Length: " + body.Length +
                    "\r\nContent-Type: application/json; charset=utf-8\r\nConnection: close\r\n\r\n"));
                pipe.Write(body);
            }
        } catch (Exception e) {
            if (!stopping) Error = e.GetType().Name + " " + e.Message;
        }
    }
    public void Dispose() {
        stopping = true;
        listener.Stop();
        if (!worker.Join(9000)) throw new Exception("Fixture did not stop");
    }
}

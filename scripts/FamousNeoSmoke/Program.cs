// Run isolated deployments of unmodified sources from the verified npm cache.
// This tests the Neo application engine, without transaction admission or consensus.
using System.Diagnostics;
using Neo;
using Neo.Extensions;
using Neo.SmartContract.Testing;
using Neo.VM;

if (args.Length is < 2 or > 3)
    throw new ArgumentException("Expected paths to neo-solc, the verified dependency cache and optionally the router vectors.");

var compiler = Path.GetFullPath(args[0]);
var modules = Path.GetFullPath(Path.Combine(args[1], "node_modules"));
var includes = new[] { modules, Path.Combine(modules, "@uniswap/v4-core/lib"),
    Path.Combine(modules, "@uniswap/v4-periphery/lib") };
const string address = "aaaaaaaaaaaaaaaaaaaa"; // Exactly 20 bytes when decoded from JSON.
const string chainlink = "@chainlink/contracts/src/v0.8/";

Check("@uniswap/v4-core/src/PoolManager.sol", [address], "owner", address);
Check(chainlink + "vrf/dev/VRFCoordinatorV2_5.sol", [address], "MAX_NUM_WORDS", 500);
Check(chainlink + "functions/v1_0_0/FunctionsCoordinator.sol",
    [address, Enumerable.Repeat<object>(1, 8).ToArray(), address],
    "typeAndVersion", "Functions Coordinator v1.0.0");
Check(chainlink + "functions/v1_3_0/FunctionsCoordinator.sol",
    [address, Enumerable.Repeat<object>(1, 12).ToArray(), address, address],
    "typeAndVersion", "Functions Coordinator v1.3.0");
Check(chainlink + "functions/v1_3_0_zksync/ZKSyncFunctionsRouter.sol",
    [address, new object[] { 10, 7, "abcd", 1, new object[] { 100000, 200000 }, 1, 1 }],
    "getAdminFee", 7);

if (args.Length == 3)
{
    using var vectors = System.Text.Json.JsonDocument.Parse(File.ReadAllBytes(args[2]));
    if (vectors.RootElement.GetArrayLength() == 0) throw new InvalidDataException("Missing router cases");
    var temp = Directory.CreateTempSubdirectory("neo-router-");
    try
    {
        var source = Path.GetFullPath("tests/fixtures/solidity_compat/RouterWords.sol");
        for (var level = 0; level <= 3; level++)
        {
            var (nef, manifest) = Compile(temp.FullName, source, level);
            var engine = new TestEngine(true) { Fee = 1_000_000_000_000 };
            var hash = engine.GetDeployHash(nef, manifest);
            engine.Deploy<Probe>(nef, manifest);
            var index = 0;
            foreach (var row in vectors.RootElement.EnumerateArray())
            {
                var method = row.GetProperty("method").GetString()!;
                var input = Convert.FromHexString(row.GetProperty("hex").GetString()!);
                var expected = Convert.FromHexString(row.GetProperty("output").GetString()!);
                var rejected = row.GetProperty("rejected").GetBoolean();
                // Catch in Solidity so we can compare all four raw error bytes.
                var operation = rejected ? (method == "tail" ? "caughtTail" : "caught") : method;
                using var script = new ScriptBuilder();
                script.EmitDynamicCall(hash, operation, input);
                var item = engine.Execute(script.ToArray());
                var matches = rejected
                    ? item.GetSpan().SequenceEqual(expected)
                    : item.GetInteger() == new System.Numerics.BigInteger(expected, isUnsigned: true, isBigEndian: true);
                if (!matches)
                    throw new InvalidOperationException($"RouterWords.{method} -O{level} #{index} returned {item}, expected {Convert.ToHexString(expected)}");
                index++;
            }
            Console.WriteLine($"RouterWords -O{level} matched {index} EthereumJS results");
        }
    }
    finally
    {
        temp.Delete(recursive: true);
    }
}

void Check(string source, object[] data, string method, object expected)
{
    var temp = Directory.CreateTempSubdirectory("neo-solc-");
    try
    {
        Run(temp.FullName, source, data, method, expected);
    }
    finally
    {
        temp.Delete(recursive: true);
    }
}

(byte[] Nef, string Manifest) Compile(string directory, string source, int level)
{
    var name = Path.GetFileNameWithoutExtension(source);
    var prefix = Path.Combine(directory, $"{name}-O{level}");
    var start = new ProcessStartInfo(compiler) { UseShellExecute = false };
    start.ArgumentList.Add(Path.Combine(modules, source));
    foreach (var path in includes)
    {
        start.ArgumentList.Add("-I");
        start.ArgumentList.Add(path);
    }
    foreach (var arg in new[] { "--callt", "--contract", name, "--nef-source", name + ".sol", $"-O{level}", "-o", prefix })
        start.ArgumentList.Add(arg);
    using var process = Process.Start(start) ?? throw new InvalidOperationException(compiler);
    process.WaitForExit();
    if (process.ExitCode != 0) throw new InvalidOperationException($"Failed to compile {name}");

    var nef = File.ReadAllBytes(prefix + ".nef");
    var manifest = File.ReadAllText(prefix + ".manifest.json");
    return (nef, manifest);
}

void Run(string directory, string source, object[] data, string method, object expected)
{
    var name = Path.GetFileNameWithoutExtension(source);
    var (nef, manifest) = Compile(directory, source, 2);
    foreach (var native in new[] { false, true })
    {
        var engine = new TestEngine(true) { Fee = 1_000_000_000_000 };
        var hash = engine.GetDeployHash(nef, manifest);
        object payload = native ? data : System.Text.Json.JsonSerializer.Serialize(data);
        engine.Deploy<Probe>(nef, manifest, payload);
        Neo.VM.Types.StackItem Read(string operation)
        {
            using var script = new ScriptBuilder();
            script.EmitDynamicCall(hash, operation);
            return engine.Execute(script.ToArray());
        }
        var item = Read(method);
        bool matched = expected is int n ? item.GetInteger() == n : item.GetString() == (string)expected;
        if (!matched) throw new InvalidOperationException($"{name}.{method} returned {item}, expected {expected}");
        if (name == "ZKSyncFunctionsRouter")
        {
            var config = (Neo.VM.Types.Array)Read("getConfig");
            var limits = (Neo.VM.Types.Array)config[4];
            if (limits.Count != 2 || limits[0].GetInteger() != 100000 || limits[1].GetInteger() != 200000)
                throw new InvalidOperationException("Callback gas limits did not survive deployment");
        }
        Console.WriteLine($"PASS {source} {method} = {item} ({nef.Length} bytes, {(native ? "Array" : "JSON")})");
    }
}

public abstract class Probe(SmartContractInitialize init) : SmartContract(init) { }

using System.Globalization;
using System.Runtime.Loader;
using System.Security;
using System.Text;
using DataTool;
using DataTool.Helper;
using DataTool.ToolLogic.Render;
using DragonLib.Indent;
using DragonLib.XML;
using TankLib;
using TankLib.STU;
using TankLib.STU.Types;
using Tool = DataTool.Program;

internal static class Program
{
    private const int TargetBuild = 104319;

    private static int Main(string[] args)
    {
        if (args.Length != 4)
        {
            Console.Error.WriteLine("Usage: MapEntities <DataTool dir> <install> <map hex|@map list> <output dir>");
            return 2;
        }
        try
        {
            var assemblies = Path.GetFullPath(args[0]);
            AssemblyLoadContext.Default.Resolving += (context, name) =>
            {
                var path = Path.Combine(assemblies, name.Name + ".dll");
                return File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
            };
            Run(Path.GetFullPath(args[1]), args[2], Path.GetFullPath(args[3]));
            return 0;
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error);
            return 1;
        }
    }

    private static string StripXmlDeclaration(string xml)
    {
        var trimmed = xml.TrimStart();
        if (trimmed.StartsWith("<?xml", StringComparison.Ordinal))
        {
            int end = trimmed.IndexOf("?>", StringComparison.Ordinal);
            if (end >= 0) return trimmed[(end + 2)..].TrimStart();
        }
        return trimmed;
    }

    private static uint Index(string value) =>
        uint.Parse(value, NumberStyles.AllowHexSpecifier, CultureInfo.InvariantCulture);

    private static void Run(string install, string selector, string outputDir)
    {
        if (Path.Exists(outputDir))
            throw new IOException($"Choose a new output directory: {outputDir}");

        Tool.Flags = new ToolFlags
        {
            OverwatchDirectory = install,
            Language = "enUS",
            SpeechLanguage = "enUS",
            NoLanguageRegistry = true,
            Online = false,
            UseCache = false,
            CacheCDNData = false,
            TryManifestFallback = false,
            SkipKeys = true,
        };
        Tool.InitStorage(false);
        if (Tool.BuildVersion != TargetBuild)
            throw new InvalidDataException($"Expected build {TargetBuild}, found {Tool.BuildVersion}.");

        var batch = selector.StartsWith('@');
        var maps = new SortedDictionary<uint, uint?>();
        if (batch)
        {
            foreach (var line in File.ReadLines(selector[1..]))
            {
                var record = line.Split(':');
                if (record.Length != 2)
                    throw new InvalidDataException($"Expected map and header indexes: {line}");
                maps.Add(Index(record[0]), Index(record[1]));
            }
        }
        else
        {
            maps.Add(Index(selector), null);
        }
        if (maps.Count == 0)
            throw new InvalidDataException("No map headers requested.");

        var headers = new Dictionary<uint, (ulong Key, STUMapHeader Header)>();
        foreach (var key in Tool.TrackedFiles[0x9F].Order())
        {
            var header = STUHelper.GetInstance<STUMapHeader>(key);
            if (header == null) continue;
            var mapIndex = (uint)teResourceGUID.Index(header.m_map);
            if (maps.TryGetValue(mapIndex, out var requested) &&
                (requested == null || requested == (uint)teResourceGUID.Index(key)))
                headers.TryAdd(mapIndex, (key, header));
        }
        var chunks = Tool.TrackedFiles[0xBC].Order().ToLookup(key => (uint)teResourceGUID.Index(key));
        foreach (var mapIndex in maps.Keys)
        {
            if (!headers.TryGetValue(mapIndex, out var entry))
                throw new InvalidDataException($"No requested 09F map header found for map 0x{mapIndex:X4}.");
            var directory = batch ? Path.Combine(outputDir, $"{mapIndex:X4}") : outputDir;
            Export(mapIndex, entry.Key, entry.Header, chunks[mapIndex], directory, batch);
        }
    }

    private static void Export(
        uint mapIndex, ulong headerKey, STUMapHeader header, IEnumerable<ulong> chunks, string outputDir, bool batch)
    {
        var pdata = DataTool.SaveLogic.Map.GetPlaceableData(header, TankLib.Enums.teMAP_PLACEABLE_TYPE.ENTITY)
            ?? throw new InvalidDataException($"Map 0x{mapIndex:X4} has no ENTITY placeable data.");

        var rawDir = Path.Combine(outputDir, "raw");
        var entsDir = Path.Combine(outputDir, "ents");
        Directory.CreateDirectory(rawDir);
        Directory.CreateDirectory(entsDir);

        var selectors = new HashSet<ulong>();
        int chunkCount = 0;
        foreach (var key in chunks)
        {
            // The wire's flat entity indexes start after LIGHT and AREA.
            var selector = (key >> 32) & 0xFF;
            if (batch && selector is not (9 or 10 or 11)) continue;
            using var stream = IO.OpenFile(key);
            if (stream == null)
            {
                if (batch) throw new InvalidDataException($"Could not read map placement chunk 0x{key:X16}.");
                continue;
            }
            var chunkPath = Path.Combine(rawDir, teResourceGUID.AsString(key));
            using var file = File.Open(chunkPath, FileMode.CreateNew, FileAccess.Write);
            stream.CopyTo(file);
            selectors.Add(selector);
            chunkCount++;
        }
        if (batch && selectors.Count != 3)
            throw new InvalidDataException($"Map 0x{mapIndex:X4} needs LIGHT, AREA and ENTITY chunks to number placements.");
        if (chunkCount == 0)
            throw new InvalidDataException($"No 0BC placeable chunks exported for map 0x{mapIndex:X4}.");

        var settings = new DragonMLSettings
        {
            TypeSerializers = new Dictionary<Type, IDragonMLSerializer>
            {
                [typeof(teStructuredDataAssetRef<>)] = new teResourceGUIDSerializer(),
                [typeof(Guid)] = new GuidSerializer(),
            },
        };
        settings.Namespaces["tank"] = settings.Namespaces["hml"] = "https://yretenai.com/dragonml/v1";

        var worldBuilder = new StringBuilder();
        var mapEntsBuilder = new StringBuilder();
        worldBuilder.AppendLine("<entities>");
        mapEntsBuilder.AppendLine("<entities>");

        int entityIndex = 0;
        foreach (var placeable in pdata.Placeables)
        {
            if (placeable is not teMapPlaceableEntity entity) continue;
            var defName = teResourceGUID.AsString(entity.Header.EntityDefinition);
            worldBuilder.AppendLine($"  <entity index=\"{entityIndex}\" definition=\"{defName}\">");
            mapEntsBuilder.AppendLine($"  <entity index=\"{entityIndex}\" definition=\"{defName}\">");
            if (entity.InstanceData != null)
            {
                foreach (var comp in entity.InstanceData)
                {
                    if (comp == null)
                        throw new InvalidDataException($"Map 0x{mapIndex:X4} entity {entityIndex} has an undecodable component.");
                    var body = StripXmlDeclaration(DragonML.Print(comp, settings) ?? "");
                    worldBuilder.AppendLine(body);
                    mapEntsBuilder.AppendLine("<?xml version=\"1.0\" encoding=\"utf-8\"?>");
                    mapEntsBuilder.AppendLine(body);
                }
            }
            worldBuilder.AppendLine("  </entity>");
            mapEntsBuilder.AppendLine("  </entity>");
            entityIndex++;
        }

        worldBuilder.AppendLine("</entities>");
        mapEntsBuilder.AppendLine("</entities>");

        File.WriteAllText(Path.Combine(outputDir, "entities_world.xml"), worldBuilder.ToString(), Encoding.UTF8);
        var headerIndex = teResourceGUID.Index(headerKey) & 0xFFFFFFFFUL;
        File.WriteAllText(
            Path.Combine(entsDir, $"{headerIndex:X}_entities.xml"),
            mapEntsBuilder.ToString(),
            Encoding.UTF8
        );
        Console.WriteLine($"Exported map 0x{mapIndex:X4}: {chunkCount} 0BC chunks and {entityIndex} entity placements.");
    }

    private sealed class GuidSerializer : IDragonMLSerializer
    {
        public DragonMLType OverrideTarget => DragonMLType.Object;

        public object Print(
            object? value,
            Dictionary<object, int> visited,
            IndentHelperBase indent,
            string? fieldName,
            DragonMLSettings settings
        )
        {
            if (value is not Guid guid)
                throw new InvalidDataException("Expected a System.Guid value.");
            var name = fieldName == null ? "" : $" dragon:name=\"{SecurityElement.Escape(fieldName)}\"";
            if (!visited.TryGetValue(value, out var id))
            {
                id = visited.Count;
                visited.Add(value, id);
            }
            var identity = settings.UseRefId ? $" dragon:id=\"{id}\"" : "";
            return $"{indent}<Guid{identity}{name}>{guid:D}</Guid>\n";
        }
    }
}

using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;

[assembly: AssemblyTitle("notepad-rs Setup")]
[assembly: AssemblyCompany("PhoenixxLabs")]
[assembly: AssemblyProduct("notepad-rs")]

internal static class Install
{
    static readonly Assembly App = Assembly.GetExecutingAssembly();
    public static readonly string Version = ((AssemblyInformationalVersionAttribute)Attribute.GetCustomAttribute(App, typeof(AssemblyInformationalVersionAttribute))).InformationalVersion;

    public static readonly string Root = InstallDirectory();
    static string InstallDirectory()
    {
        string profile = Environment.GetEnvironmentVariable("NOTEPAD_RS_PROFILE");
        string name = String.IsNullOrEmpty(profile) ? "notepad-rs" : "notepad-rs-" + profile;
        if (name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) throw new ArgumentException("Invalid profile.");
        return Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"), "Programs", name);
    }

    static string Editor { get { return Path.Combine(Root, "notepad-rs.exe"); } }
    public static bool Installed { get { return File.Exists(Editor); } }

    public static Stream Resource(string name)
    {
        var data = App.GetManifestResourceStream(name);
        if (data == null) throw new IOException("Setup is missing " + name);
        return data;
    }

    public static void Open(string args)
    {
        Process.Start(new ProcessStartInfo(Editor, args) { UseShellExecute = false, WorkingDirectory = Root });
    }

    public static void Apply(bool removing)
    {
        int code = Run(removing, "--quiet");
        if (code == 5) throw new IOException("Open notepad-rs --setup to restore Windows Notepad with administrator approval, then retry.");
        if (code != 0) throw new IOException("Setup stopped (code " + code + "). See notepad-rs-install.log in your temporary folder.");
    }

    // Use the editor's native deployment code for shortcuts, registration and removal.
    public static int Run(bool removing, string options)
    {
        string dir = Path.Combine(Path.GetTempPath(), "notepad-rs-" + Guid.NewGuid().ToString("N"));
        string exe = Path.Combine(dir, "notepad-rs.exe");
        Directory.CreateDirectory(dir);
        try {
            using (var input = Resource("notepad-rs.exe"))
            using (var output = new FileStream(exe, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                input.CopyTo(output);
            var start = new ProcessStartInfo(exe, (removing ? "--uninstall " : "--install ") + options) {
                WorkingDirectory = dir, UseShellExecute = false
            };
            using (var child = Process.Start(start)) {
                child.WaitForExit();
                return child.ExitCode;
            }
        } finally {
            try { File.Delete(exe); Directory.Delete(dir); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }
}

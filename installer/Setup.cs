using System;
using System.IO;
using System.Linq;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

internal class SetupWindow
{
    readonly Window window;
    readonly Button primary, cancel, remove;
    readonly CheckBox launch;
    bool removing, busy, done;

    T Find<T>(string name) { return (T)window.FindName(name); }
    void Text(string name, string value) { Find<TextBlock>(name).Text=value; }

    public SetupWindow(bool uninstall)
    {
        using (var stream = Install.Resource("Setup.xaml")) window = (Window)XamlReader.Load(stream);
        var panel = Find<Grid>("Panel");
        double scale=Math.Min(1,Math.Min((SystemParameters.WorkArea.Width-28)/770,(SystemParameters.WorkArea.Height-60)/504));
        panel.LayoutTransform = new ScaleTransform(scale,scale);
        using (var stream = Install.Resource("notepad.ico")) {
            var icons = new IconBitmapDecoder(stream,BitmapCreateOptions.PreservePixelFormat,BitmapCacheOption.OnLoad);
            window.Icon = icons.Frames.OrderBy(frame=>Math.Abs(frame.PixelWidth-32)).First();
            Find<Image>("ProductIcon").Source=icons.Frames.OrderByDescending(frame=>frame.PixelWidth).First();
        }
        var waves=Find<Canvas>("Waves");
        var ink=new LinearGradientBrush(Color.FromRgb(97,167,255),Color.FromRgb(246,117,202),0);
        for(int i=0;i<44;i++) {
            var wave=new Polyline {Stroke=ink,StrokeThickness=0.95,Opacity=0.29+0.23*Math.Sin(i*0.12)};
            for(int x=-2;x<=252;x+=2) {
                double y=220+i*2.6+60*Math.Sin(0.017*x+i*.053)+0.16*(125-x);
                wave.Points.Add(new Point(x,y));
            }
            waves.Children.Add(wave);
        }
        primary=Find<Button>("Primary");
        cancel=Find<Button>("Cancel");
        remove=Find<Button>("Remove");
        launch=Find<CheckBox>("Launch");
        Find<Button>("Types").Click+=delegate { OpenEditor("--default-apps"); };
        Find<Button>("WindowsNotepad").Click+=delegate { OpenEditor("--windows-notepad"); };
        bool installed=Install.Installed;
        Text("Version","Version "+Install.Version+"\nWindows x64");
        Text("Location",Install.Root);
        Find<TextBlock>("Location").ToolTip=Install.Root;
        if (installed) {
            Text("Heading","Manage notepad-rs");
            Text("Intro","Update or repair the editor for this account. Your notes, open tabs and settings stay in place.");
            primary.Content="Update or repair";
            remove.Visibility=Visibility.Visible;
        }
        Find<Hyperlink>("Terms").Click+=delegate {
            string text="";
            foreach(string name in new[]{"COMMERCIAL-LICENSE.md","LICENSE"}) {
                using(var reader=new StreamReader(Install.Resource(name))) text+=reader.ReadToEnd()+"\r\n\r\n";
            }
            new Window {Owner=window,Title="notepad-rs licences",WindowStartupLocation=WindowStartupLocation.CenterOwner,
                Width=610,Height=460,Content=new TextBox {Text=text,IsReadOnly=true,TextWrapping=TextWrapping.Wrap,
                Padding=new Thickness(25),VerticalScrollBarVisibility=ScrollBarVisibility.Auto,FontSize=14}}.ShowDialog();
        };
        window.Closing+=delegate(object sender,System.ComponentModel.CancelEventArgs e){e.Cancel=busy;};
        cancel.Click+=delegate{window.Close();};
        remove.Click+=delegate{ConfirmRemoval();};
        primary.Click+=delegate{
            if (!done) { Begin(); return; }
            if (!removing && launch.IsChecked==true) OpenEditor("");
            window.Close();
        };
        if(uninstall) ConfirmRemoval();
    }
    void OpenEditor(string arguments)
    {
        try { Install.Open(arguments); }
        catch(Exception e) { MessageBox.Show(window,e.Message,"Open notepad-rs"); }
    }

    void Status(string heading,string intro,string message)
    {
        Text("Heading",heading);Text("Intro",intro);Text("Message",message);
        Find<StackPanel>("Options").Visibility=Visibility.Collapsed;
        Find<StackPanel>("Status").Visibility=Visibility.Visible;
        Find<ProgressBar>("Progress").Visibility=busy ? Visibility.Visible : Visibility.Collapsed;
        remove.Visibility=Visibility.Collapsed;
        cancel.IsEnabled=primary.IsEnabled=!busy;
    }
    void ConfirmRemoval()
    {
        removing=true;
        primary.Content="Uninstall";
        primary.IsDefault=false;
        Status("Uninstall notepad-rs?","Remove notepad-rs and its shortcuts from this account.",
            "Your notes and settings will be kept. Close all notepad-rs windows before continuing.");
    }
    void Begin()
    {
        if(busy) return;
        busy=true;
        Status(removing?"Removing notepad-rs":"Setting up notepad-rs","Please keep this window open.",Install.Root);
        var worker = new Thread(delegate(){
            Exception error=null;
            try {Install.Apply(removing);} catch(Exception e){error=e;}
            window.Dispatcher.BeginInvoke(new Action(delegate{
                busy=false;
                if(error!=null) {
                    Status("Setup needs attention","Resolve the problem below and try again.",error.Message);
                    primary.Content="Try again";
                    return;
                }
                done=true;
                if (removing) {
                    Status("notepad-rs removed","Your notes and settings are still available.","You can close setup now.");
                } else {
                    Status("notepad-rs is ready",launch.IsChecked==true
                        ? "Click Finish to open notepad-rs."
                        : "Open notepad-rs from your Start menu.","Optional Windows settings");
                    Find<StackPanel>("WindowsOptions").Visibility=Visibility.Visible;
                }
                primary.Content=removing?"Close":"Finish";
                cancel.Visibility=Visibility.Collapsed;
            }));
        });
        worker.SetApartmentState(ApartmentState.STA);
        worker.Start();
    }
    void Preview(string file)
    {
        var panel=Find<Grid>("Panel");
        var size=new Size(770,504);
        panel.Measure(size);panel.Arrange(new Rect(size));panel.UpdateLayout();
        var bitmap=new RenderTargetBitmap(770,504,96,96,PixelFormats.Pbgra32);
        panel.Background=window.Background;
        panel.UpdateLayout();
        bitmap.Render(panel);
        var encoder=new PngBitmapEncoder();
        encoder.Frames.Add(BitmapFrame.Create(bitmap));
        using(var output=File.Create(file))encoder.Save(output);
    }

    [STAThread]
    static int Main(string[] args)
    {
        bool quiet=Array.IndexOf(args,"--quiet")>=0;
        bool uninstall=Array.IndexOf(args,"--uninstall")>=0;
        bool preview=args.Length==2 && args[0]=="--preview";
        try {
            if (!preview && args.Any(a=>a!="--quiet" && a!="--setup" && a!="--install" &&
                    a!="--uninstall" && a!="--all-users" && a!="--system-notepad")) return 2;
            if (uninstall && (args.Contains("--install") || args.Contains("--system-notepad"))) return 2;
            if (args.Contains("--setup") && args.Length!=1) return 2;
            using(var gate=new Mutex(false,@"Local\PhoenixxLabs.notepad-rs.Setup")) {
                if(!gate.WaitOne(0))throw new IOException("Another instance of notepad-rs setup is already running.");
                try {
                    if (!preview && (quiet || args.Contains("--install") || args.Contains("--all-users") || args.Contains("--system-notepad")))
                        return Install.Run(uninstall, String.Join(" ",args.Where(a=>a!="--install" && a!="--uninstall")));
                    else {
                        var ui=new SetupWindow(uninstall);
                        if(preview)ui.Preview(args[1]);else ui.window.ShowDialog();
                    }
                } finally {gate.ReleaseMutex();}
            }
            return 0;
        } catch(Exception e) {
            if(quiet || preview) Console.Error.WriteLine(e);
            else MessageBox.Show(e.Message,"notepad-rs Setup",MessageBoxButton.OK,MessageBoxImage.Error);
            return 1;
        }
    }
}
